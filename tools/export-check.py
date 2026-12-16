#!/usr/bin/env python3
"""Checks what `netglance --check-recorder` left (tasks 5.2, 5.3): the JSON
parses and holds the CSV's rows, and the backup made before the clear holds
the totals from before it.

  tools/export-check.py EXPORT_DIR DATA_DIR
"""
import csv, glob, json, sqlite3, sys

out, data = sys.argv[1], sys.argv[2]
rows = list(csv.DictReader(open(f"{out}/export.csv")))
doc = json.load(open(f"{out}/export.json"))
same = len(doc["rows"]) == len(rows) and all(
    int(r["download_bytes"]) == j["download"] and int(r["upload_bytes"]) == j["upload"] and r["start"] == j["start"]
    for r, j in zip(rows, doc["rows"]))
print(("ok  " if same else "FAIL") + f" the JSON parses and holds the CSV's {len(rows)} rows")
rx, tx = map(int, open(f"{out}/totals.txt").read().split())
backups = glob.glob(f"{data}/backup/*.sqlite3")
kept = (0, 0)
if backups:
    db = sqlite3.connect(f"file:{backups[0]}?mode=ro", uri=True)
    kept = db.execute("SELECT coalesce(sum(rx), 0), coalesce(sum(tx), 0) FROM daily").fetchone()
ok = len(backups) == 1 and kept == (rx, tx)
print(("ok  " if ok else "FAIL") + f" the backup holds the totals from before the clear: {kept[0]} / {kept[1]}")
sys.exit(0 if same and ok else 1)
