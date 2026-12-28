#!/usr/bin/env bash
set -euo pipefail
python3 - <<'PY'
import json, os, urllib.request
key=os.environ["HOTDATA_API_KEY"]; ws=os.environ["HOTDATA_WORKSPACE_ID"]; db=os.environ["HOTDATA_DATABASE_ID"]
def q(sql):
    body=json.dumps({"sql":sql,"dialect":"clickhouse","params":{}}).encode()
    req=urllib.request.Request("https://api.hotdata.dev/v1/query",data=body,method="POST")
    req.add_header("Authorization",f"Bearer {key}")
    req.add_header("X-Workspace-Id",ws); req.add_header("X-Database-Id",db)
    req.add_header("Content-Type","application/json")
    with urllib.request.urlopen(req,timeout=90) as r:
        return json.loads(r.read())
for label,sql in [
  ("e2e_bare", "SELECT count(*) AS c FROM logitemv3 WHERE body LIKE '%hotdata pipeline ingest%'"),
  ("e2e_public", "SELECT count(*) AS c FROM public.logitemv3 WHERE body LIKE '%hotdata pipeline ingest%'"),
  ("modal_bare", "SELECT count(*) AS c FROM logitemv3 WHERE body LIKE '%modal-verify%'"),
  ("modal_public", "SELECT count(*) AS c FROM public.logitemv3 WHERE body LIKE '%modal-verify%'"),
]:
    try:
        data=q(sql)
        print(label, data.get("rows", data))
    except Exception as e:
        print(label, "ERR", e)
print("db_id_len", len(db))
PY