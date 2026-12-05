// Northline's lab integration exposes fixed read queries through MCP.
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

type tool struct {
	Name        string         `json:"name"`
	Description string         `json:"description"`
	InputSchema map[string]any `json:"inputSchema"`
}

type operation struct{ name, description, table, projectField string }

type source struct {
	namespace string
	register  operation
	related   []operation
}

func (s source) operations() []operation {
	return append([]operation{s.register}, s.related...)
}

type request struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id"`
	Method  string          `json:"method"`
	Params  struct {
		ProtocolVersion string            `json:"protocolVersion"`
		Name            string            `json:"name"`
		Arguments       map[string]string `json:"arguments"`
	} `json:"params"`
}

func configuredSource() (source, error) {
	switch os.Getenv("NORTHLINE_SOURCE") {
	case "crm":
		return source{"crm", operation{"contacts", "Read designated customer contacts.", "", "project_id"}, nil}, nil
	case "documents":
		return source{"docs", operation{"contracts", "Read signed contract clauses.", "", "project_id"}, nil}, nil
	case "", "field":
		return source{"field", operation{"projects", "List sites, project IDs, superintendents and upcoming milestones.", "projects", "id"}, []operation{
			{"purchase_orders", "Read material, supplier, required, promised and received dates.", "purchase_orders", "project_id"},
			{"inspections", "Read inspection outcomes and follow-up instructions.", "inspections", "project_id"},
		}}, nil
	default:
		return source{}, fmt.Errorf("configure NORTHLINE_SOURCE as field, crm, or documents")
	}
}

func files(name string) (string, error) {
	if name == "contacts" {
		data, err := os.ReadFile("/records/accounts.json")
		if err != nil {
			return "", err
		}
		return string(data), nil
	}
	paths, err := filepath.Glob("/records/*.md")
	if err != nil {
		return "", err
	}
	out := []map[string]string{}
	for _, path := range paths {
		data, err := os.ReadFile(path)
		if err != nil {
			return "", err
		}
		title, _, _ := strings.Cut(string(data), "\n")
		words := strings.Fields(strings.TrimPrefix(title, "# "))
		if len(words) == 0 {
			return "", fmt.Errorf("document lacks an identifier")
		}
		out = append(out, map[string]string{"id": words[0], "project_id": strings.TrimSuffix(filepath.Base(path), ".md"), "text": string(data)})
	}
	data, err := json.Marshal(out)
	return string(data), err
}

// Each synthetic store owns its keys. The same catalog both describes the
// optional MCP filter and validates it on dispatch, including direct RPC calls.
type projectKeys []string

func (keys projectKeys) schema() map[string]any {
	return map[string]any{"type": "string", "enum": keys, "description": "Omit to compare all projects. Use one listed key to scope this read."}
}

func (keys projectKeys) filter(args map[string]string) (string, error) {
	if len(args) == 0 {
		return "", nil
	}
	key, ok := args["project_id"]
	if !ok || len(args) != 1 {
		return "", fmt.Errorf("only project_id is accepted; omit it to list records")
	}
	if !slices.Contains(keys, key) {
		return "", fmt.Errorf("unknown project_id %q for this source; omit the filter or use one of %v", key, keys)
	}
	return key, nil
}

func rows(ctx context.Context, op operation) ([]map[string]any, error) {
	var data string
	if op.table == "" {
		text, err := files(op.name)
		if err != nil {
			return nil, err
		}
		data = text
	} else {
		// Table names are from the fixed operation registry. Model input never enters SQL.
		stmt := "SELECT COALESCE(json_agg(r ORDER BY id),'[]') FROM operations." + op.table + " r"
		out, err := exec.CommandContext(ctx, "psql", "-XAtq", "--no-password", "-v", "ON_ERROR_STOP=1", "-c", stmt).Output()
		if err != nil {
			return nil, fmt.Errorf("database read failed; check the field connector's PostgreSQL connection")
		}
		data = string(out)
	}
	var records []map[string]any
	err := json.Unmarshal([]byte(data), &records)
	return records, err
}

func keysFrom(records []map[string]any, field string) (projectKeys, error) {
	keys := projectKeys{}
	for _, r := range records {
		key, ok := r[field].(string)
		if !ok || key == "" {
			return nil, fmt.Errorf("source record lacks %s", field)
		}
		keys = append(keys, key)
	}
	slices.Sort(keys)
	return slices.Compact(keys), nil
}

func (s source) list(ctx context.Context) ([]tool, error) {
	records, err := rows(ctx, s.register)
	if err != nil {
		return nil, err
	}
	keys, err := keysFrom(records, s.register.projectField)
	if err != nil {
		return nil, err
	}
	tools := []tool{}
	for _, op := range s.operations() {
		properties := map[string]any{}
		if len(keys) > 0 {
			properties["project_id"] = keys.schema()
		}
		tools = append(tools, tool{op.name, op.description, map[string]any{"type": "object", "properties": properties, "additionalProperties": false}})
	}
	return tools, nil
}

func (s source) call(ctx context.Context, name string, args map[string]string) (string, error) {
	for _, op := range s.operations() {
		if name != op.name {
			continue
		}
		records, err := rows(ctx, op)
		if err != nil {
			return "", err
		}
		var keys projectKeys
		if len(args) > 0 {
			owner := records
			if op != s.register {
				owner, err = rows(ctx, s.register)
				if err != nil {
					return "", err
				}
			}
			keys, err = keysFrom(owner, s.register.projectField)
			if err != nil {
				return "", err
			}
		}
		project, err := keys.filter(args)
		if err != nil {
			return "", err
		}
		if project != "" {
			records = slices.DeleteFunc(records, func(r map[string]any) bool { return r[op.projectField] != project })
		}
		log.Printf("read tool=%s project=%q records=%d", name, project, len(records))
		return envelope(s.namespace+"_"+name, project, records)
	}
	return "", fmt.Errorf("unknown tool; consult tools/list")
}

// The connector supplies its native record ID and the reference the search client sees.
func envelope(toolName, project string, records []map[string]any) (string, error) {
	for _, record := range records {
		id, ok := record["id"].(string)
		if !ok || id == "" {
			return "", fmt.Errorf("record lacks an identifier")
		}
		record["ref"] = toolName + "/" + id
	}
	result := map[string]any{"records": records}
	if project != "" {
		result["project_id"] = project
		if len(records) == 0 {
			result["guidance"] = "This project has no records in this tool. Omit project_id to compare all sites."
		}
	}
	body, err := json.Marshal(result)
	return string(body), err
}

func (s source) serve(w http.ResponseWriter, r *http.Request) {
	if r.Method != "POST" {
		w.Header().Set("Allow", "POST")
		http.Error(w, "Use POST", 405)
		return
	}
	var req request
	if json.NewDecoder(http.MaxBytesReader(w, r.Body, 16384)).Decode(&req) != nil || req.JSONRPC != "2.0" {
		http.Error(w, "Invalid RPC request", 400)
		return
	}
	if len(req.ID) == 0 {
		w.WriteHeader(http.StatusAccepted)
		return
	}
	reply := map[string]any{"jsonrpc": "2.0", "id": req.ID}
	switch req.Method {
	case "initialize":
		v := req.Params.ProtocolVersion
		if v != "2025-03-26" && v != "2025-06-18" && v != "2025-11-25" {
			v = "2025-06-18"
		}
		reply["result"] = map[string]any{"protocolVersion": v, "capabilities": map[string]any{"tools": map[string]any{}}, "serverInfo": map[string]string{"name": "northline", "version": "1.0"}}
	case "ping":
		reply["result"] = map[string]any{}
	case "tools/list":
		ctx, cancel := context.WithTimeout(r.Context(), 4*time.Second)
		defer cancel()
		tools, err := s.list(ctx)
		if err != nil {
			reply["error"] = map[string]any{"code": -32603, "message": "Cannot list project keys. Check the connector's data source and try again."}
			log.Print(err)
		} else {
			reply["result"] = map[string]any{"tools": tools}
		}
	case "tools/call":
		ctx, cancel := context.WithTimeout(r.Context(), 4*time.Second)
		defer cancel()
		text, err := s.call(ctx, req.Params.Name, req.Params.Arguments)
		if err != nil {
			text = err.Error()
		}
		reply["result"] = map[string]any{"isError": err != nil, "content": []map[string]string{{"type": "text", "text": text}}}
	default:
		reply["error"] = map[string]any{"code": -32601, "message": "Unknown method"}
	}
	w.Header().Set("Content-Type", "application/json")
	if err := json.NewEncoder(w).Encode(reply); err != nil {
		log.Print(err)
	}
}
func main() {
	mux := http.NewServeMux()
	s, err := configuredSource()
	if err != nil {
		log.Fatal(err)
	}
	mux.HandleFunc("/mcp", s.serve)
	server := http.Server{Addr: ":8080", Handler: mux, ReadHeaderTimeout: 3 * time.Second, ReadTimeout: 8 * time.Second, WriteTimeout: 8 * time.Second}
	log.Fatal(server.ListenAndServe())
}
