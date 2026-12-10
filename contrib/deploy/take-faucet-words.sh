#!/usr/bin/env bash
# lataris-take-faucet-words: show the faucet wallet's 24 recovery words once, then shred the file
# (contrib/deploy/README.md, "Backups"). provision.sh installs it as /usr/local/sbin/lataris-take-faucet-words
# on the faucet machine; it writes the words to /root/lataris-faucet-recovery.json when it creates the wallet.
#
#   lataris-take-faucet-words [FILE]          (as root, in an interactive SSH session: ssh -t)
#
# It prints the words, asks you to copy them offline (paper, or an encrypted offline store), and shreds
# the file only after you type SHRED. Anything else keeps the file, to run it again. The encrypted
# alternative, which keeps a copy of the password too, is lataris-backup-secrets.
set -euo pipefail
case "${1:-}" in -h|--help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;; esac
f="${1:-/root/lataris-faucet-recovery.json}"
[ "$(id -u)" = 0 ] || { echo "lataris-take-faucet-words: run as root" >&2; exit 1; }
[ -e "$f" ] || { echo "lataris-take-faucet-words: no $f: the words were taken already (or this is not the faucet machine)" >&2; exit 1; }
[ -t 0 ] && [ -t 1 ] || { echo "lataris-take-faucet-words: run it in an interactive terminal (ssh -t), never into a file or a pipe" >&2; exit 1; }

echo "The faucet wallet's recovery words ($f). Whoever has them can spend the faucet's coins."
echo
python3 -I - "$f" <<'EOF'
import json, sys
try:
    d = json.load(open(sys.argv[1]))
except (OSError, ValueError) as e:
    sys.exit("cannot read %s: %s" % (sys.argv[1], e))
words = str(d.get("mnemonic", "")).split()
if not words:
    sys.exit("%s holds no mnemonic" % sys.argv[1])
for i in range(0, len(words), 6):
    print("  " + "   ".join("%2d. %-10s" % (n + 1, w) for n, w in enumerate(words[i:i + 6], start=i)))
if d.get("passphrase"):
    print("\n  and its passphrase (needed with the words): %s" % d["passphrase"])
EOF
echo
read -r -p "Type SHRED once the words are copied offline (anything else keeps the file): " answer
if [ "$answer" = SHRED ]; then
  shred -u "$f"
  # Off the screen and out of the terminal's scrollback.
  printf '\033[3J\033[H\033[2J'
  echo "lataris-take-faucet-words: $f shredded. Keep the copy offline."
else
  echo "lataris-take-faucet-words: kept $f; run this again once the words are copied."
fi
