#!/usr/bin/env bash
# lataris-backup-secrets: the faucet's wallet password and recovery words, and the node's identity keys,
# encrypted, for an offline copy (contrib/deploy/README.md, "Backups"). Installed as /usr/local/sbin/lataris-backup-secrets on the
# faucet machine by provision.sh.
#
#   lataris-backup-secrets [--recipient age1…] > faucet-secrets.tar.age
#   ssh root@<faucet machine> lataris-backup-secrets > faucet-secrets.tar.age     (from the operator's machine)
#
# It writes one age-encrypted tar to standard output (never to a terminal): the password file, the
# 24 words (/root/lataris-faucet-recovery.json, while it is still on the machine), the node's RPC
# credentials, and the node's identity keys on this machine (/var/lib/lataris/<network>/p2pidentity.key:
# light clients pin their fingerprints, so a lost key means a new release; docs/INCIDENT_RESPONSE.md). Only a
# network with a faucet installs it (the testnet's); main's key is kept by lataris-snapshot alone. The
# recipient is LTR_BACKUP_AGE_RECIPIENT (/etc/lataris/backup.env) unless given; only its private key, kept
# offline, decrypts it. Once the archive is verified offline
# (age -d -i key.txt faucet-secrets.tar.age | tar -tv), delete the words from the machine:
#   shred -u /root/lataris-faucet-recovery.json
set -euo pipefail
recipient=""
while [ $# -gt 0 ]; do
  case "$1" in
    --recipient) recipient="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "lataris-backup-secrets: unknown argument $1" >&2; exit 2 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "lataris-backup-secrets: run as root" >&2; exit 1; }
if [ -z "$recipient" ] && [ -f /etc/lataris/backup.env ]; then
  recipient="$(sed -n 's/^LTR_BACKUP_AGE_RECIPIENT=//p' /etc/lataris/backup.env | tail -1)"
fi
[[ "$recipient" == age1* ]] || { echo "lataris-backup-secrets: no age recipient (--recipient or LTR_BACKUP_AGE_RECIPIENT)" >&2; exit 1; }
[ ! -t 1 ] || { echo "lataris-backup-secrets: redirect the output to a file" >&2; exit 1; }
files=()
for f in /etc/lataris/faucet-wallet.password /root/lataris-faucet-recovery.json /etc/lataris/node-rpc.env \
         /var/lib/lataris/*/p2pidentity.key; do
  [ -e "$f" ] && files+=("${f#/}")
done
[ -e /etc/lataris/faucet-wallet.password ] || { echo "lataris-backup-secrets: no /etc/lataris/faucet-wallet.password: not the faucet machine?" >&2; exit 1; }
[ -e /root/lataris-faucet-recovery.json ] || echo "lataris-backup-secrets: the words are no longer on this machine (only the password is in the archive)" >&2
tar -C / --numeric-owner -cf - "${files[@]}" | age -r "$recipient"
echo "lataris-backup-secrets: archived ${files[*]}" >&2
