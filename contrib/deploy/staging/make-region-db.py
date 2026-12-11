#!/usr/bin/env python3
"""Write a small country file in the MaxMind DB format (the one DB-IP Lite uses) for the staging
rehearsal, so /api/region reads a real file without the rehearsal fetching anything from the internet.

  python3 -I make-region-db.py OUT.mmdb

It places a few documentation networks in countries (the rehearsal's own clients are private
addresses, which no country file places, so they get no hint). Standard library only.
"""
import ipaddress
import struct
import sys

NETWORKS = [("198.51.100.0/24", "ES"), ("203.0.113.0/24", "BR"), ("192.0.2.0/25", "RS"), ("2001:db8::/32", "JP")]


def text(s):
    b = s.encode()
    return bytes([0x40 | len(b)]) + b


def uint(kind, n):
    b = n.to_bytes(4, "big").lstrip(b"\0")
    return bytes([(kind << 5) | len(b)]) + b


def build(networks):
    countries = []
    tree = [[None, None]]  # each record: None, ("node", n) or ("data", i)
    for net, country in networks:
        n = ipaddress.ip_network(net)
        # An IPv4 network lives under ::/96 of the IPv6 tree: 96 zero bits, then its own.
        if n.version == 4:
            bits, length = int(n.network_address), n.prefixlen + 96
        else:
            bits, length = int(n.network_address), n.prefixlen
        if country not in countries:
            countries.append(country)
        data = countries.index(country)
        at = 0
        for i in range(length):
            if n.version == 4:
                bit = 0 if i < 96 else (bits >> (31 - (i - 96))) & 1
            else:
                bit = (bits >> (127 - i)) & 1
            if i == length - 1:
                tree[at][bit] = ("data", data)
            else:
                rec = tree[at][bit]
                if rec is None or rec[0] != "node":
                    tree.append([None, None])
                    rec = ("node", len(tree) - 1)
                    tree[at][bit] = rec
                at = rec[1]
    blob = b""
    offsets = []
    for c in countries:
        offsets.append(len(blob))
        blob += b"\xe1" + text("country") + b"\xe1" + text("iso_code") + text(c)
    count = len(tree)

    def value(rec):
        if rec is None:
            return count
        return rec[1] if rec[0] == "node" else count + 16 + offsets[rec[1]]

    out = b""
    for left, right in tree:
        out += value(left).to_bytes(3, "big") + value(right).to_bytes(3, "big")
    out += b"\0" * 16 + blob + b"\xab\xcd\xefMaxMind.com"
    meta = [
        ("binary_format_major_version", uint(5, 2)), ("binary_format_minor_version", uint(5, 0)),
        ("build_epoch", bytes([4, 2]) + struct.pack(">I", 1700000000)), ("database_type", text("DBIP-Country-Lite")),
        ("description", b"\xe0"), ("ip_version", uint(5, 6)), ("languages", b"\x00\x04"),
        ("node_count", uint(6, count)), ("record_size", uint(5, 24)),
    ]
    out += b"\xe9" + b"".join(text(k) + v for k, v in meta)
    return out


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with open(sys.argv[1], "wb") as f:
        f.write(build(NETWORKS))
