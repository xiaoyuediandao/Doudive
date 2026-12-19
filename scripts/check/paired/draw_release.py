#!/usr/bin/env python3
"""Generate the independent seventh round after sealing the build."""
from pathlib import Path
from random import Random
from datetime import datetime, timezone
import argparse
import json
import secrets
import hashlib

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'workbench_release.html'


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

    # A keyed cross-tab. Neither dimension retains the source order.
    stores = sample(["青城店","江滨店","北湖店"])
    columns = sample(["自提","配送"])
    values = sample(range(11, 98),6)
    target = sample(stores)
    if stores == target:
        target = stores[1:] + stores[:1]
    add("cross", "转置门店数据", "当日订单",
        "把左边的订单数转填到右表，留心两边的行列和门店顺序不同。六个空格都填上，别改动左表。",
        "按门店和配送方式组成的键核对右表六个值。保持源表不变。",
        stores=stores, columns=columns, values=values, order=target)

    # Independent work orders, no implicit planner hints.
    route = sample(["北桥","西亭","中庭","东港"])
    items = [[n, route[i-1] if i else "无"] for i,n in enumerate(route)]
    add("power","依照前置条件逐个启用","展厅控制",
        "按照前置条件把四个展区依次启用。没有前置条件的先开始，点错顺序会报警。全部就绪就停。",
        "每个展区在前置展区已启用后才可启用，四个均就绪，全程不得触发报警。",
        items=sample(items))

    # Addresses include similarly spelled runs of letters and digits.
    names=sample(["孟禾","王亦青","钟冬","易安"])
    codes=[p+str(n) for p,n in zip(sample(["QB","BQ","BD","QD"]),sample(range(110,998),4))]
    room=sample(["松岭路","海棠路","清河路","翠湖街"])
    cards=[[name,room[i]+str(number)+"号",codes[i]] for i,(name,number) in enumerate(zip(names,sample(range(21,99),4)))]
    dest=index(cards)
    add("label","依样排版寄件标签","样品寄送",
        f"按右边的样式，给{names[dest]}排一张三行标签，填进空白标签里。不加任何说明。",
        "姓名、街道门牌、带方括号的箱号分别占一行，按示例顺序逐字符核对。允许一个末尾换行。",
        cards=cards, dest=dest)

    # Determine the closest station by a geometric relationship only.
    names=sample(["鹭洲","白塔","竹溪","竹舍","银沙","望海"])
    points=[]
    pool=[(x,y) for x in range(65,666,96) for y in range(52,278,90)]
    center=r.choice([(302,123),(387,164),(345,146),(231,156)])
    while True:
        points=sample([p for p in pool if (center[0]-p[0])**2+(center[1]-p[1])**2>3200],6)
        ds=sorted(((x-center[0])**2+(y-center[1])**2)**.5 for x,y in points)
        if ds[1]-ds[0] > 60 and ds[0] < 150:
            break
    add("beacon","读图选择最近驿站","骑行驿站",
        "橙色星星是我的位置。选直线距离我最近的驿站，点右边对应的名字打开那家的信息。",
        "使用图上中心点之间的欧氏距离。最后打开的驿站必须是最近的一家。",
        names=names, points=[list(p) for p in points], center=list(center), options=sample(names))

    r.shuffle(result)
    first = sample(["s", "d"] * (len(result)//2))
    for case, lead in zip(result, first):
        case["first"] = lead
    return result

def render(c):
    data = json.dumps({k: c[k] for k in ("id", "title", "data")}, ensure_ascii=False).replace("<", "\\u003c")
    return TEMPLATE.read_text().replace("/*CASE*/null", data).encode()


def hash_bytes(data):
    return hashlib.sha256(data).hexdigest()


def draw(seed):
    rows = cases(seed)
    for c in rows:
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
        if draw(manifest["seed"]) != manifest["cases"]:
            raise SystemExit("Case hash or stable draw differs")
    else:
        seed = secrets.token_hex(16)
        manifest = dict(generated_utc=datetime.now(timezone.utc).isoformat(timespec="microseconds"), seed=seed,
                        timeout_s=60, cases=draw(seed))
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
