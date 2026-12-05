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
	"regexp"
	"strings"
	"time"
)

type tool struct {
	Name        string         `json:"name"`
	Description string         `json:"description"`
	InputSchema map[string]any `json:"inputSchema"`
}

type operation struct{ name, description, table string }

var tables = []operation{
	{"projects", "List sites, project IDs, superintendents and upcoming milestones.", "projects"},
	{"purchase_orders", "Read material, supplier, required, promised and received dates, optionally for one project.", "purchase_orders"},
	{"inspections", "Read inspection outcomes and follow-up instructions, optionally for one project.", "inspections"},
}
var projectID = regexp.MustCompile(`^PRJ-[0-9]{3}$`)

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

func operations() []operation {
	switch os.Getenv("NORTHLINE_SOURCE") {
	case "crm":
		return []operation{{"contacts", "Look up designated customer contacts by project ID.", ""}}
	case "documents":
		return []operation{{"contracts", "Read signed contract clauses by project ID.", ""}}
	default:
		return tables
	}
}

func files(name, project string) (string, error) {
	if name == "contacts" {
		data, err := os.ReadFile("/records/accounts.json")
		if err != nil {
			return "", err
		}
		var accounts []map[string]string
		if err = json.Unmarshal(data, &accounts); err != nil {
			return "", err
		}
		selected := []map[string]string{}
		for _, a := range accounts {
			if project == "" || a["project_id"] == project {
				selected = append(selected, a)
			}
		}
		data, err = json.Marshal(selected)
		return string(data), err
	}
	paths, err := filepath.Glob("/records/PRJ-*.md")
	if err != nil {
		return "", err
	}
	out := []map[string]string{}
	for _, path := range paths {
		if project != "" && filepath.Base(path) != project+".md" {
			continue
		}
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

func list() []tool {
	tools := make([]tool, 0, len(tables))
	for _, t := range operations() {
		properties := map[string]any{}
		if t.name != "projects" {
			properties["project_id"] = map[string]string{"type": "string", "description": "Omit to list records across projects. For a single site use an ID returned by field_projects."}
		}
		tools = append(tools, tool{t.name, t.description, map[string]any{"type": "object", "properties": properties, "additionalProperties": false}})
	}
	return tools
}
func call(ctx context.Context, name string, args map[string]string) (string, error) {
	for _, t := range operations() {
		if name != t.name {
			continue
		}
		filter := ""
		for k, v := range args {
			if k != "project_id" || name == "projects" || !projectID.MatchString(v) {
				return "", fmt.Errorf("invalid project filter")
			}
			filter = " WHERE project_id = '" + v + "'"
		}
		if t.table == "" {
			text, err := files(t.name, args["project_id"])
			if err == nil {
				log.Printf("read tool=%s project=%q", name, args["project_id"])
			}
			return text, err
		}
		// The table comes from the fixed tool registry. The optional ID has a closed PRJ-NNN grammar.
		stmt := "SELECT COALESCE(json_agg(r),'[]') FROM (SELECT * FROM operations." + t.table + filter + " ORDER BY id LIMIT 100) r"
		data, err := exec.CommandContext(ctx, "psql", "-XAtq", "--no-password", "-v", "ON_ERROR_STOP=1", "-c", stmt).Output()
		if err != nil {
			return "", fmt.Errorf("database read failed")
		}
		log.Printf("read tool=%s project=%q", name, args["project_id"])
		return string(data), nil
	}
	return "", fmt.Errorf("unknown tool")
}

// The connector supplies its native record ID and the reference the search client sees.
func envelope(toolName, project, data string) (string, error) {
	var records []map[string]any
	if err := json.Unmarshal([]byte(data), &records); err != nil {
		return "", err
	}
	prefix := "field"
	switch os.Getenv("NORTHLINE_SOURCE") {
	case "crm":
		prefix = "crm"
	case "documents":
		prefix = "docs"
	}
	for _, record := range records {
		id, ok := record["id"].(string)
		if !ok || id == "" {
			return "", fmt.Errorf("record lacks an identifier")
		}
		record["ref"] = prefix + "_" + toolName + "/" + id
	}
	result := map[string]any{"records": records}
	if project != "" {
		result["project_id"] = project
		if len(records) == 0 {
			result["guidance"] = "No records matched this project filter. Omit project_id to search across sites, or call field_projects to discover valid IDs."
		}
	}
	body, err := json.Marshal(result)
	return string(body), err
}

func serve(w http.ResponseWriter, r *http.Request) {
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
		reply["result"] = map[string]any{"tools": list()}
	case "tools/call":
		ctx, cancel := context.WithTimeout(r.Context(), 4*time.Second)
		defer cancel()
		text, err := call(ctx, req.Params.Name, req.Params.Arguments)
		if err == nil {
			text, err = envelope(req.Params.Name, req.Params.Arguments["project_id"], text)
		}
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
	mux.HandleFunc("/mcp", serve)
	server := http.Server{Addr: ":8080", Handler: mux, ReadHeaderTimeout: 3 * time.Second, ReadTimeout: 8 * time.Second, WriteTimeout: 8 * time.Second}
	log.Fatal(server.ListenAndServe())
}
