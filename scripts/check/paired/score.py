#!/usr/bin/env python3
"""Validate first attempts and convert own-view events to relative timings.

This only consumes the lab's local files. It never controls either app.
"""
import argparse
import hashlib
import json
from datetime import datetime, timezone
from pathlib import Path
from statistics import median
from provenance import ordered

CONTACT = {'pointerdown','keydown','input','change','click','wheel','drop'}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def read(path):
    return json.loads(path.read_text())


def score(folder, case, client, manifest, timeout):
    name = case['id']+client
    base = folder/('run-'+name)
    run = read(base/'result.json')
    require(run['id']==case['id'] and run['who']==client and run['run']==name, name)
    require(hashlib.sha256((base/'index.html').read_bytes()).hexdigest()==case['sha256'], name+" page drift")
    require((folder/case['id']/'prompt.txt').read_text().strip()==case['prompt'], name+" prompt drift")
    t = read(base/'enter.json')
    require(run['time']==t and 0 <= t['after']-t['before'] < 2500, name+" clock")
    before = t['before']
    entered = datetime.fromtimestamp(before/1000,timezone.utc)
    require(entered > datetime.fromisoformat(manifest['generated_utc']), name+" not a fresh draw")
    raw = [json.loads(x) for x in (base/'events.jsonl').read_text().splitlines()]
    ready = [e for e in raw if e['event']=='ready']
    require(len(ready)==1 and ready[0]['received']<before and all((e['width'],e['height'])==(1280,560)
            for e in raw if e['event'] in ('page','ready')), name+" view not mounted or overflow")
    events = []
    first, final, points, maximum, errors = None, None, None, None, 0
    for item in raw:
        op = item['event']
        if op in ('page','ready'):
            continue
        require(op in CONTACT|{'grade'}, name+" unexpected event "+op)
        time = item['time']-before
        require(time>=0, name+" input before Return")
        if time>timeout*1000:
            continue
        if op in CONTACT:
            if first is None:
                first = time
            events.append([time,op,item.get('node','')])
        else:
            points,maximum = item['score'],item['max']
            require(first is not None and 0<=points<=maximum and (points==maximum)==item['pass'], name+" invalid score")
            errors = max(errors,item.get('errors',0))
            final = (time if final is None else final) if item['pass'] else None
            events.append([time,op,points,maximum,errors])
    additional = {}
    if (base/'ui.json').is_file():
        sample=read(base/'ui.json')
        busy,idle=sample["busy_ms"],sample["idle_ms"]
        require(sample["before"]==before and sample["samples"]>0, name+" interface clock")
        if idle is not None:
            require(0 <= busy <= idle <= timeout*1000, name+" invalid idle observation")
        additional["interface"] = dict(last_busy_ms=busy, first_idle_ms=idle, samples=sample["samples"])
    return dict(client=client, submitted_utc=entered.isoformat(timespec='milliseconds'),
                enter_window_ms=t['after']-before, first_ms=first, verified_ms=final,
                passed=final is not None, score=points, maximum=maximum, errors=errors, events=events, **additional)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('folder',type=Path)
    p.add_argument('output',type=Path)
    p.add_argument('--reference-version',required=True)
    opt=p.parse_args()
    build=read(opt.output/'build.json')
    manifest=read(opt.output/'draw.json')
    require(ordered(opt.output,build,manifest),"not sealed")
    pairs=[]
    for c in manifest['cases']:
        a,b = (score(opt.folder,c,who,manifest,manifest['timeout_s']) for who in ('d','s'))
        require((a['submitted_utc']<b['submitted_utc'])==(c["first"]=="d"),c['id']+" order drift")
        pairs.append(dict(id=c['id'],d=a,s=b))
        print(c['id'],a['first_ms'],a['verified_ms'],b['first_ms'],b['verified_ms'])
    for who in ('d','s'):
        complete = [p[who]['verified_ms'] for p in pairs if p[who]['passed']]
        matched = [p[who]['verified_ms'] for p in pairs if p['d']['passed'] and p['s']['passed']]
        print(who,len(complete),'matched median',median(matched) if matched else '—')
    output = dict(executable=build['signed_executable'], reference_version=opt.reference_version,
                  draw=hashlib.sha256((opt.output/'draw.json').read_bytes()).hexdigest(), pairs=pairs)
    file = opt.output/'results.json'
    if file.exists():
        require(read(file)==output,"Saved results do not match raw input")
        print('Matches recorded results.')
    else:
        file.write_text(json.dumps(output,ensure_ascii=False,indent=1)+"\n")


if __name__=='__main__':
    main()
