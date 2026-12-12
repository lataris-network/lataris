// randomx-cross: RandomX-LTR answers from go-randomx, an implementation in Go that shares no code with the vendored
// C++ (crates/ltr-randomx). scripts/randomx_cross.sh builds it twice (hardware floating point and JIT where Go has
// one; `purego`: software floating point and AES) and compares both with the Rust side's files.
//
//	randomx-cross vectors <in.json>     print the answers for testdata/randomx/vectors.json's inputs
//	randomx-cross oracle <in.json>      print the answers for a list of {seed, header} pairs (pow_oracle.json)
//
// The configuration is go-randomx's VMConfigV2 (upstream's version 2 defaults) with the Argon2 salt
// "LTR/RandomX/1" (SPEC [POW-4]). Before anything else it checks itself against upstream's first version-2 vector,
// with the stock salt, so a broken build cannot produce answers.
package main

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"

	randomx "git.gammaspectra.live/P2Pool/go-randomx/v5"
)

const latarisSalt = "LTR/RandomX/1"

type vector struct {
	Name     string `json:"name"`
	Key      string `json:"key,omitempty"`
	KeyHex   string `json:"key_hex,omitempty"`
	Input    string `json:"input,omitempty"`
	InputHex string `json:"input_hex,omitempty"`
	Hash     string `json:"hash"`
}

type vectorFile struct {
	Vectors []vector `json:"vectors"`
}

type oracleEntry struct {
	Seed   string `json:"seed"`
	Header string `json:"header"`
	Hash   string `json:"hash"`
}

type oracleFile struct {
	Entries []oracleEntry `json:"entries"`
}

func fail(format string, args ...any) {
	fmt.Fprintf(os.Stderr, "randomx-cross: "+format+"\n", args...)
	os.Exit(1)
}

func config(salt string) randomx.VMConfig {
	params := randomx.VMConfigV2.Parameters
	params.ArgonSalt = []byte(salt)
	return randomx.NewVMConfig(params, randomx.ProgramFrequencyV2)
}

// hasher keeps one cache and VM for the last key.
type hasher struct {
	cfg   randomx.VMConfig
	flags randomx.Flags
	key   string
	cache *randomx.Cache
	vm    *randomx.VM
}

func newHasher(salt string) *hasher {
	return &hasher{cfg: config(salt), flags: randomx.GetFlags() | randomx.RANDOMX_FLAG_V2, key: "\x00none"}
}

func (h *hasher) hash(key, input []byte) string {
	if string(key) != h.key {
		if h.vm != nil {
			_ = h.vm.Close()
			_ = h.cache.Close()
		}
		cache, err := randomx.NewCacheWithConfig(h.flags, h.cfg)
		if err != nil {
			fail("cache: %v", err)
		}
		cache.Init(key)
		vm, err := randomx.NewVMWithConfig(h.flags, cache, nil, h.cfg, true)
		if err != nil {
			fail("vm: %v", err)
		}
		h.cache, h.vm, h.key = cache, vm, string(key)
	}
	var out [randomx.RANDOMX_HASH_SIZE]byte
	h.vm.CalculateHash(input, &out)
	return hex.EncodeToString(out[:])
}

func field(text, hexText string) []byte {
	if hexText != "" {
		b, err := hex.DecodeString(hexText)
		if err != nil {
			fail("bad hex %q", hexText)
		}
		return b
	}
	return []byte(text)
}

func main() {
	if len(os.Args) != 3 {
		fail("usage: randomx-cross vectors|oracle <in.json>")
	}
	// Upstream's own first version-2 answer (src/tests/tests.cpp, test 1a), stock salt.
	stock := newHasher("RandomX\x03")
	if got := stock.hash([]byte("test key 000"), []byte("This is a test")); got != "22ec6b861b3eb23686b2efbad69513c967ecfce80983df66c9c5b4fbfb4cdb6f" {
		fail("go-randomx does not reproduce upstream's v2 vector: %s", got)
	}
	_ = stock.vm.Close()
	_ = stock.cache.Close()

	data, err := os.ReadFile(os.Args[2])
	if err != nil {
		fail("%v", err)
	}
	h := newHasher(latarisSalt)
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	switch os.Args[1] {
	case "vectors":
		var f vectorFile
		if err := json.Unmarshal(data, &f); err != nil {
			fail("%v", err)
		}
		for i := range f.Vectors {
			v := &f.Vectors[i]
			v.Hash = h.hash(field(v.Key, v.KeyHex), field(v.Input, v.InputHex))
		}
		_ = enc.Encode(f)
	case "oracle":
		var f oracleFile
		if err := json.Unmarshal(data, &f); err != nil {
			fail("%v", err)
		}
		for i := range f.Entries {
			e := &f.Entries[i]
			e.Hash = h.hash(field("", e.Seed), field("", e.Header))
		}
		_ = enc.Encode(f)
	default:
		fail("unknown command %q", os.Args[1])
	}
}
