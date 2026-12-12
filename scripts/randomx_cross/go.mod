// The independent check of RandomX-LTR (scripts/randomx_cross.sh). go-randomx is pinned twice: by version here and
// in go.sum (the module's SHA-256 tree hash), and by its commit and module-zip SHA-256 in randomx_cross.sh, which
// checks both before it builds anything.
module lataris.invalid/randomx-cross

go 1.26

require git.gammaspectra.live/P2Pool/go-randomx/v5 v5.0.1

require (
	git.gammaspectra.live/P2Pool/blake2b v0.42.1 // indirect
	github.com/klauspost/cpuid/v2 v2.4.0 // indirect
	golang.org/x/crypto v0.54.0 // indirect
	golang.org/x/sys v0.47.0 // indirect
)
