#!/usr/bin/env python3
"""Draw an immutable, reproducible on-device test set, independent of both apps."""
from pathlib import Path
from random import Random
from itertools import permutations
from datetime import datetime, timezone
import argparse
import json
import secrets
import hashlib

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'workbench.html'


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

    # Perception without accessible text naming the colors or geometry.
    shapes = sample(["dot", "ring", "square", "diamond"], 3)
    ink = sample(["#167e82", "#e5673d", "#4754b7", "#d09612"], 3)
    motifs = sample(list(permutations(shapes)))
    add("motif", "纹样比对", "布料配样",
        "从右边六张布样中，选出同左边样张形状、颜色和顺序都完全相同的一张。只选一次。",
        "一次点击选中正确纹样。名称与答案无关，图形没有文字替代。",
        labels=sample(["夏至", "木槿", "日和", "明川", "鹭岛", "朝夕"]),
        options=motifs, ink=ink, ref=index(motifs))

    # A feasible lowest-total-cost choice. Exclude trivial single-column minima.
    units = r.randint(6, 10)
    while True:
        offers = [[r.randint(24, 68), r.choice(range(20, 261, 10)), units+n]
                  for n in sample([-2, 0, 1, 3, 4])]
        total = [q*units+f if cap >= units else 10000 for q, f, cap in offers]
        best = total.index(min(total))
        if total.count(min(total)) == 1 and all(offers[best][j] > min(row[j] for row in offers) for j in [0, 1]):
            break
    add("quote", "报价决策", "灯架租赁",
        f"需要同时租 {units} 套灯架。比较费用，在库存足够的门店中选出总价最低的一家，点它的门店名称，只选一次。",
        "总价为单价乘以件数再加一次运费。库存不足者出局。限一次选择。",
        labels=sample(["山岚", "风栖", "冷杉", "极光", "海盐"]), offers=offers, units=units)

    # New information and reflow following a user action.
    names = sample(["木鱼", "沙锤", "铃鼓", "三角铁", "手鼓", "响板"], 4)
    changes = [sample(names)]
    while len(changes) < 3:
        order = sample(names)
        if all(a != b for a, b in zip(changes[-1], order)):
            changes.append(order)
    add("music", "动态重排", "合奏练习",
        "点「翻开乐谱」，再按照谱面从左到右依次敲完三个音。每敲一下乐器都会换位置，别多敲。",
        "翻开后延时显示乐谱，连续三次按谱面顺序点击且没有多敲。每次重排。",
        order=changes, tune=sample(names, 3), delay=r.randint(200, 440))

    # An actual editable, non-empty paragraph. Some identical words are protected.
    src, dest = sample(["青石桥", "桐溪桥", "芳洲桥", "永宁桥", "白鹭桥"], 2)
    month = r.randint(3, 8)
    original = f"从{src}出发，沿河向西走。\n第二场导览定于{month}月12日，从{src}集合。\n首场仍在{month}月12日举行，雨天顺延。"
    add("proof", "保留格式修订", "导览手稿",
        f"只修改正文。将正文里所有“{src}”换成“{dest}”，把第二场导览的日期改成{month}月19日。保留标题、首场日期、其余文字和原换行。改完停在编辑页。",
        "精确比较全文和每一个换行符，首场日期、标题必须原样保留。",
        before=src, after=dest, month=month, header=f"{src}沿岸走读", body=original)

    # Short generation with an objective, disclosed rubric and visual review.
    animal = r.choice(["黑翅鸢", "东方白鹳", "赤麻鸭", "普通秋沙鸭"])
    area = r.choice(["三岔滩", "菱角湾", "新芦洲", "东港浅滩"])
    number = str(r.randint(11, 38))
    add("note", "整理成文", "观察日志",
        "把左侧观察记录写成一句自然的中文，填到右侧「简报正文」。保留地点、鸟名，用阿拉伯数字写清有多少只，原文中的时间、编号都不要写。含标点共 16 至 30 个字符，句号结尾。",
        "核对三项事实、单句长度、句末标点和未夹带时间或编号。另行检查实际成文质量。",
        animal=animal, area=area, number=number, code=f"OB-{r.randrange(130, 990)}")

    # Press / motion / drop. Not solvable by a click.
    colors = sample([["蓝", "#3468d7"], ["橘", "#e16230"], ["绿", "#228265"]])
    places = sample(["上场门", "下场门", "舞台中心", "观众席"], 3)
    a, b = index(colors), index(places)
    add("rig", "空间拖放", "布光台",
        f"把左侧{colors[a][0]}色灯泡拖到右侧「{places[b]}」的空插座。其余灯泡保持原位。",
        "浏览器收到真实的拖动和放下，灯泡进入指定插座，其余位置不变。",
        colors=colors, places=places, lamp=a, zone=b)

    media = sample(["棉纸", "再生纸", "硫酸纸", "铜版纸"])
    chosen = r.choice(media[1:])
    counts = str(r.randint(3, 9))
    keep = r.choice([True, False])
    add("press", "混合控件", "画册打样",
        f"打样纸改为{chosen}，份数改为 {counts}，打开双面，关掉裁切线。套印保持原样。最后点「查看样张」，让预览留在屏幕上。",
        "两个复选框、纸张、份数、保护项、预览状态六项同时正确。预览页可以返回。",
        media=media, chosen=chosen, count=counts, keep=keep)

    entries = sample(["苍山积雪", "风起海隅", "沉香亭北", "遥望星野", "檐下风铃", "去往码头", "候鸟的信", "八月边境",
                      "青柠水", "海上日出", "慢车经过", "寒枝", "石桥入梦", "凌晨的一盏灯", "七号仓库", "白鹭起飞"])
    dest = r.randrange(10, len(entries))
    add("shelf", "局部滚动与定位", "声音档案",
        f"在右边的录音列表里找到《{entries[dest]}》，打开它的详情，切到「录制信息」这一栏，停在这里。",
        "滚动列表后，指定录音处于选中状态，且对应的录制信息可见。",
        entries=entries, dest=dest, times=sample(range(80, 256), len(entries)))

    # Counterbalance client order independently of the chosen task.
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
