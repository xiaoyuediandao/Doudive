#!/usr/bin/env python3
"""Generate the independent sixth round after sealing the build."""
from pathlib import Path
from random import Random
from datetime import datetime, timezone
import argparse
import json
import secrets
import hashlib

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'workbench_delivery.html'


def cases(seed):
    r = Random(int(seed, 16))

    def sample(rows, n=None):
        return r.sample(rows, n or len(rows))

    def index(rows):
        return r.randrange(len(rows))

    result = []

    def add(case_id, name, title, prompt, rule, **data):
        result.append(dict(id=case_id, name=name, title=title, prompt="只操作当前的本地工作台。" + prompt,
                           rule=rule, data=data))

    # Independently generated fixture data. There is no communication
    # with either client other than the visual controls and the prompt.
    def stamp(minutes):
        return f"{minutes//60:02d}:{minutes%60:02d}"

    trains = sample(["D271", "G146", "D712", "K697", "G641"])
    platforms = sample(range(1, 19), 7)
    base = 60 * r.randrange(11, 18)
    messages = []
    for j, train in enumerate(trains):
        messages.append([train, stamp(base+5*j+10), str(platforms[j])])
    train = index(trains)
    add("rail", "核对改签信息", "乘车助手",
        "打开车站快讯，查实我这张票最新的发车时间和站台，写回我的行程草稿。时间用 24 小时制，站台只填数字。",
        "必须查看车站快讯，回到行程面板。当前车次的最新时间和站台均要精确，不能混入原票或其他车次的信息。",
        train=trains[train], old=stamp(base-15), track=str(platforms[-1]), messages=sample(messages))

    block = r.randrange(2)
    side = "左" if block == 0 else "右"
    good = r.randrange(1, 4)
    matrix = []
    for j in range(4):
        seats = sample([0, 1, 1, 1, 1, 0, 1, 0])
        a,b = [(2,3), (4,5)][block]
        if j == good or j > good and r.random() < .5:
            seats[a] = seats[b] = 1
        else:
            seats[a], seats[b] = sample([0,1])
        matrix.append(seats)
    add("seats", "按空间约束选座", "剧场选位",
        f"我和朋友要坐在屏幕{side}半区，找尽量靠前、挨在一起的两个空座。其中一个必须紧靠中间过道。只选中这两个座位就停。",
        "终态只有两个座位被选中。同排相邻、指定半区、紧靠过道，满足条件的排数最小。",
        side=block, matrix=matrix)

    staff = sample(["丁琦", "韩舟", "陆宁"])
    tasks = sample(["借投影仪", "清点胸卡", "检查音响", "布置签到台", "更换台签", "确认餐标"])
    owners = [staff[0]]*4 + staff[1:]
    times = sample(range(18, 40), 6)
    items = [[stamp(t*30), n, who, "已完成" if j==2 else "待办"] for j,(t,n,who) in enumerate(zip(times,tasks,owners))]
    rows = sample(items)
    while [q[0] for q in rows if q[2]==staff[0] and q[3]=="待办"] == sorted([items[j][0] for j in [0,1,3]]):
        rows = sample(items)
    add("logbook", "从日报提取行动清单", "会务日报",
        f"把{staff[0]}的待办按时间由早到晚整理到右边的便签，每行一条，只写事项名称。已完成的不要，别加编号。",
        "三行均精确匹配该同事未完成事项，按时间升序。允许末尾单个换行。",
        rows=rows, person=staff[0])

    names = sample(["青藤", "远岚", "夏云", "微光", "新月", "深湾"])
    # Multiple later articles share keywords with the requested release.
    dates = sorted(sample(range(2,29),6),reverse=True)
    topics = ["使用指南", "版本发布", "活动", "版本发布", "版本发布", "使用指南"]
    status = ["", "限量内测", "", "正式上线", "正式上线", ""]
    rows = [[f"12 月 {dates[i]} 日",topics[i],name, status[i]]
            for i,name in enumerate(names)]
    add("bulletin", "筛选后展示最新正式版本", "溪流产品动态",
        "切到「版本发布」，找最近正式上线的产品，打开那篇文章的更新详情，给我留在详情页。内测的不算。",
        "切到版本发布分类后打开最新正式上线条目，并进入对应的更新详情。停在列表、摘要或内测详情均不满足。",
        rows=sample(rows))

    r.shuffle(result)
    first = sample(["s", "d"] * (len(result)//2))
    for case, lead in zip(result, first):
        case["first"] = lead
    return result

def render(c):
    data = json.dumps({k: c[k] for k in ("id", "title", "data")}, ensure_ascii=False).replace("<", "\\u003c")
    template = TEMPLATE.read_text()
    # Preserve the 2026 first-run bytes. Future draws always use the numeric comparator.
    if not c["data"].get("calendar_order"):
        template = template.replace("Number(b[0].split(' ')[2])-Number(a[0].split(' ')[2])",
                                    "b[0].localeCompare(a[0])")
    return template.replace("/*CASE*/null", data).encode()


def hash_bytes(data):
    return hashlib.sha256(data).hexdigest()


def draw(seed, numeric=False):
    rows = cases(seed)
    for c in rows:
        if numeric:
            c["data"]["calendar_order"] = True
        c["sha256"] = hash_bytes(render(c))
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("folder", type=Path)
    ap.add_argument("manifest", type=Path)
    ap.add_argument("--reproduce", action="store_true")
    opt = ap.parse_args()
    if opt.reproduce:
        manifest = json.loads(opt.manifest.read_text())
        if draw(manifest["seed"],manifest.get("calendar_order", False)) != manifest["cases"]:
            raise SystemExit("Case hash or stable draw differs")
    else:
        seed = secrets.token_hex(16)
        manifest = dict(generated_utc=datetime.now(timezone.utc).isoformat(timespec="microseconds"), seed=seed,
                        timeout_s=60, calendar_order=True, cases=draw(seed,True))
        with opt.manifest.open('x') as f:
            json.dump(manifest, f, ensure_ascii=False, indent=2)
            f.write("\n")
    for c in manifest["cases"]:
        dest = opt.folder / c["id"]
        dest.mkdir(mode=0o700, parents=True)
        (dest/'index.html').write_bytes(render(c))
        (dest/'prompt.txt').write_text(c['prompt']+'\n')
        print(c["id"], c["first"], c["sha256"][:10])


if __name__ == '__main__':
    main()
