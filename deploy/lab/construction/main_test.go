package main

import (
	"fmt"
	"math/rand"
	"slices"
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
