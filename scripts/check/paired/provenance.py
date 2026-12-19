"""Check chronology without rewriting old second-resolution manifests."""
import hashlib
import json
from datetime import datetime


def ordered(folder, build, draw):
    sealed = datetime.fromisoformat(build["sealed_utc"])
    generated = datetime.fromisoformat(draw["generated_utc"])
    if sealed != generated:
        return sealed < generated
    # On a legacy same-second tie require separately recorded subsecond
    # evidence bound to the immutable bytes of BOTH source manifests.
    path = folder / "times.json"
    if (not path.is_file() or "." in build["sealed_utc"]
            or "." in draw["generated_utc"]):
        return False
    evidence = json.loads(path.read_text())
    prev = int(sealed.timestamp()) * 10**9
    for tag in ("build", "draw"):
        item = evidence[tag]
        created = datetime.fromisoformat(item["created_utc"])
        modified_ns = item["mtime_ns"]
        payload = (folder / (tag+".json")).read_bytes()
        if (item["sha256"] != hashlib.sha256(payload).hexdigest()
                or json.loads(payload) != (build if tag == "build" else draw)
                or created.replace(microsecond=0) != sealed
                or modified_ns//10**9 != int(sealed.timestamp())
                or not prev < round(created.timestamp()*10**6)*1000 <= modified_ns):
            return False
        prev = modified_ns
    return True
