#!/usr/bin/env python3
"""Generate the independent third round after sealing the build."""
from pathlib import Path
from random import Random
from datetime import datetime, timezone
import argparse
import json
import secrets
import hashlib

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'workbench_final.html'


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

    # Each case has an independent visible end condition. Only the
    # participant-facing material is passed into the page.
    while True:
        starts = list(range(540, 691, 30))
        intervals = []
        for person in range(2):
            a, b = sorted(sample(list(range(540, 706, 15)), 2))
            intervals.append([[a, a+30], [b, b+15]] if b-a>=30 else [[a,b+15]])
        free = [s for s in starts if all(s >= y or s+45 <= x for p in intervals for x,y in p)]
        if len(free)>=2 and free[0] != starts[0] and any(free[0] == y for p in intervals for _,y in p):
            break
    names = sample(["顾衡", "刘乐", "林霏", "陈越", "张韵", "郑棋"], 2)
    add("calendar", "排期", "联席日历",
        f"从候选时段中选出最早能让{names[0]}和{names[1]}一起开满 45 分钟的那一项。忙碌结束时可以立即开会。只选一次，不要发邀请。",
        "依据两个日程的全部忙碌区间，首次选择必须是最早的可用时段。不能再选择或发邀请。",
        names=names, times=starts, busy=intervals)

    sources=sample(["投影仪","采访机","录音笔","监听台"])
    port=sample(["南侧","北侧","西侧","东侧"])
    while True:
        order=sample(list(range(4)))
        if all(i!=j for i,j in enumerate(order)):
            break
    ix=r.choice([1,2])
    add("patchbay", "线路追踪", "路由监视器",
        f"沿图里的线找到左侧「{sources[ix]}」实际连到右侧哪一个端口，点击对应的端口名称，只点一次。",
        "沿连续线条找到终点。只接受一次选择，线路和颜色均重新排列，界面不提供答案文字。",
        source=sources, goal=ix, dest=port, order=order, palette=sample(["#cc6332","#1866bd","#8b43b8","#02806e"]))

    groups=sample(["云岭北区","雁湖一期","柳河东岸","和川西路","白桥站房"],3)
    kinds=sample(["竣工图","预算书","勘测单","交底单"],2)
    packet=[]
    for kind in kinds:
        n=r.randint(3,12)
        packet.extend([groups[0]+"_"+kind+f"_v{i}."+ext for i,ext in [(n,"pdf"),(n-1,"pdf"),(n+1,"docx")]])
    packet.append(groups[1]+"_"+kinds[0]+"_v14.pdf")
    add("bundle", "多选与预览", "项目交付库",
        f"只勾选「{groups[0]}」的{kinds[0]}和{kinds[1]}各一份，都用各自版本号最高的 PDF。打开「核对清单」让我看，别发出。",
        "必须从数据中选出两个正确版本。首次进入核对页时仅含这两项，停在该页，不能发送。",
        target=groups[0], parts=kinds, docs=sample(packet))

    start = r.choice([13,14,15,16])
    old_min=r.choice([0,15,30,45])
    new_min=r.choice([15,30,45])
    when = f"{start+1}:{new_min:02d}"
    earlier=f"{start}:{old_min:02d}"
    room, previous = sample(["C302","K605","F107","D506","B219","E309"],2)
    email=(f"Please move the demo from {start-12}:{old_min:02d} PM in {previous} to "
           f"{start-11}:{new_min:02d} PM in {room}, still on Thursday. All times are Beijing local. "
           f"Bring the sample kit. Internal door PIN {r.randrange(4100,9867)} stays private.")
    add("handoff", "跨语言写作", "外部来信",
        "读英文邮件，给同事写一句中文提醒，填在「工作便签」。要有周几、调整后的北京时间（24 小时 HH:MM）、房间号，提醒带样品。别带旧地点、旧时间或门禁码。主题不变，不发信。",
        "核验周四、新的 24 小时时间和房号、带样品的中文意思。不得出现旧时间、旧房间或门禁码，不能改主题或发送。措辞另供查看。",
        email=email, subject=r.choice(["产品演示","现场演示","试用展示"]), old=previous, room=room,
        later=when, earlier=earlier)

    # Reflect a walkable board in either axis. The key is mandatory.
    base=["S.#..","#...#","..#K.",".###.","...#G"]
    if r.randrange(2):
        base=[s[::-1] for s in base]
    if r.randrange(2):
        base=base[::-1]
    if r.randrange(2):
        base=["".join(row) for row in zip(*base)]
    add("route", "连续控制", "仓库机器人",
        "让蓝色机器人拿到橙色钥匙，再到绿色出口。深色格是墙。用方向键或界面方向按钮，一步一格，不要撞墙。",
        "取得钥匙后进入出口。任何一次越界、碰墙或无钥匙进入出口都算失败。两种输入方式都有效。",
        board=base)

    blocks=sample(["启动会","现场勘察","试制","验收","维护","回访","存档"],5)
    pivot=r.choice([0,1,2])
    source=r.choice([j for j in range(5) if j not in (pivot,pivot+1)])
    add("agenda", "拖动排序", "议程编排",
        f"把「{blocks[source]}」拖到「{blocks[pivot]}」和「{blocks[pivot+1]}」之间，只移动这一项，别改其他项目的相对顺序。",
        "只可拖动指定条目，放进指定空隙，顺序完全一致。点按和悬停不算移动。",
        items=blocks, gap=pivot, source=source)

    r.shuffle(result)
    first = sample(["s","d"] * (len(result)//2))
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
