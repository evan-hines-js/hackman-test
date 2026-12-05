package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"math/rand"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
)

// Permuting and replacing the register must change discovery and dispatch together.
func TestProjectFiltersFollowTheSource(t *testing.T) {
	rng := rand.New(rand.NewSource(55))
	for trial := 0; trial < 100; trial++ {
		rows := []map[string]any{}
		for i := 0; i < 8; i++ {
			rows = append(rows, map[string]any{"site": fmt.Sprintf("key-%d", rng.Uint64())})
		}
		rows = append(rows, rows[0])
		rng.Shuffle(len(rows), func(i, j int) { rows[i], rows[j] = rows[j], rows[i] })
		keys, err := keysFrom(rows, "site")
		if err != nil || len(keys) != 8 {
			t.Fatal(keys, err)
		}
		advertised := keys.schema()["enum"].(projectKeys)
		for _, key := range append(slices.Clone(keys), "missing", "") {
			value, err := keys.filter(map[string]string{"project_id": key})
			if (err == nil) != slices.Contains(advertised, key) || (err == nil && value != key) {
				t.Fatal(key, value, err)
			}
		}
		if value, err := keys.filter(nil); value != "" || err != nil {
			t.Fatal(value, err)
		}
		if _, err := keys.filter(map[string]string{"unexpected": keys[0]}); err == nil {
			t.Fatal("accepted unknown argument")
		}
	}
}

// Drive the MCP handler against a replaceable field register. Only the psql
// process is substituted, so discovery and tool calls use the production paths.
func TestMCPRejectsStaleKeysAndPreservesEmptyReads(t *testing.T) {
	dir := t.TempDir()
	psql := `#!/bin/sh
case "$*" in
  *operations.projects*) cat "$FIXTURE_DIR/projects.json" ;;
  *operations.inspections*) cat "$FIXTURE_DIR/inspections.json" ;;
  *) exit 1 ;;
esac
`
	if err := os.WriteFile(filepath.Join(dir, "psql"), []byte(psql), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("FIXTURE_DIR", dir)
	t.Setenv("NORTHLINE_SOURCE", "field")
	seed := func(table, records string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(dir, table+".json"), []byte(records), 0600); err != nil {
			t.Fatal(err)
		}
	}
	seed("projects", `[{"id":"site-A"},{"id":"site-B"}]`)
	seed("inspections", `[{"id":"incident-5","project_id":"site-A"}]`)
	s, err := configuredSource()
	if err != nil {
		t.Fatal(err)
	}
	type result struct {
		Tools   []tool
		IsError bool
		Content []struct{ Text string }
	}
	rpc := func(method string, params any) result {
		t.Helper()
		body, err := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
		if err != nil {
			t.Fatal(err)
		}
		rec := httptest.NewRecorder()
		s.serve(rec, httptest.NewRequest("POST", "/mcp", bytes.NewReader(body)))
		var response struct {
			Result result
			Error  json.RawMessage
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &response); err != nil || rec.Code != 200 || response.Error != nil {
			t.Fatalf("invalid RPC response %s", rec.Body.String())
		}
		return response.Result
	}
	list := rpc("tools/list", nil)
	var advertised []any
	for _, tool := range list.Tools {
		if tool.Name == "inspections" {
			advertised = tool.InputSchema["properties"].(map[string]any)["project_id"].(map[string]any)["enum"].([]any)
		}
	}
	if !reflect.DeepEqual(advertised, []any{"site-A", "site-B"}) {
		t.Fatal(advertised)
	}
	lookup := func(key string) result {
		args := map[string]string{}
		if key != "" {
			args["project_id"] = key
		}
		return rpc("tools/call", map[string]any{"name": "inspections", "arguments": args})
	}
	for _, scope := range []string{"", "site-A", "site-B"} {
		r := lookup(scope)
		var data struct{ Records []struct{ ID string } }
		if r.IsError || len(r.Content) != 1 || json.Unmarshal([]byte(r.Content[0].Text), &data) != nil {
			t.Fatal(r)
		}
		if scope == "site-B" {
			if data.Records == nil || len(data.Records) != 0 {
				t.Fatalf("known site without incidents: %v", data)
			}
		} else if len(data.Records) != 1 || data.Records[0].ID != "incident-5" {
			t.Fatal(data)
		}
	}
	seed("projects", `[{"id":"site-C"}]`)
	for _, scope := range []string{"site-A", "guessed"} {
		r := lookup(scope)
		if !r.IsError || len(r.Content) != 1 || !strings.Contains(r.Content[0].Text, "site-C") {
			t.Fatal(r)
		}
	}
}
