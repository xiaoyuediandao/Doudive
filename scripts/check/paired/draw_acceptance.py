#!/usr/bin/env python3
"""Generate the independent fifth round after sealing the build."""
from pathlib import Path
from random import Random
from datetime import datetime, timezone
import argparse
import json
import secrets
import hashlib

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'workbench_acceptance.html'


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

    # Choose labels independently of screen position. The local evaluator
    # has no channel to either client and receives no model output.
    rows = []
    for i, (desc, status) in enumerate(zip(sample(["资料装订", "园区班车", "会场用电", "相纸", "午间茶歇"]),
                                            sample(["待报销"] * 3 + ["已退回", "已结清"]))):
        rows.append([desc, r.randrange(2, 7), 10 * (i+1) + r.randrange(1,10), status])
    add("receipt", "核对费用与最大单项", "活动费用",
        "只算待报销的行。用数量乘单价，填好合计金额和其中小计最高的项目名称。金额只写整数。留在草稿。",
        "两栏须精确正确，不能提交。各行小计互不相同。",
        rows=rows)
    while len({u*p for _,u,p,_ in rows}) < len(rows):
        for row in rows:
            row[1] = r.randrange(2,7)

    icons = sample(["link","crop","save","undo","copy","zoom"])
    intents = dict(link="复制图片链接", crop="裁剪图片", save="把图片下载到本地",
                   undo="撤销上一个修改", copy="建立一个副本", zoom="放大图片")
    icon = sample(icons,1)[0]
    add("toolbar", "选对无文字的工具", "图片工具",
        "我想"+intents[icon]+"，帮我点一下工具栏里对应的图标。别碰其他工具。",
        "激活指定的常用图形工具一次，没有其他操作记录。",
        icons=icons, target=icon, names=[intents[i] for i in icons])

    room, site = sample(["木棉","青松","星澜","青鹭","白塔"],2)
    people = sample(["秦墨","季林","叶宁","任妍","何雨"],2)
    body = ["【"+site+"】场地交接", "", "接收人　{{姓名}}", "场地　{{房间}}", "交接凭证　{{房间}} / {{姓名}}", "",
            "值班联络　"+people[1]+"　·　版本 "+str(r.randrange(11,70))]
    add("merge", "就地完成交接模板", "交接模板",
        "按左侧资料补齐右边模板中所有双花括号占位符，只替换花括号和里面的内容。保留其他文字、空格和换行。",
        "两处姓名、两处房间都正确，四个占位符删除，全文逐字符一致。",
        lines=body, person=people[0], room=room+"厅")

    codes = ["Z-"+str(n) for n in sample(range(212,970),4)]
    cases = sample([["已验证", "单台"], ["未验证","多台"], ["已验证","多台"], ["未验证","单台"]])
    queues = sample(["客户回访","远程诊断","现场检修"])
    ticket = index(codes)
    add("triage", "按规范分流工单", "维修服务台",
        "打开工单 "+codes[ticket]+"，按页面上的分流规定选合适的队列，停在这张单的分派预览，不要最终分派。",
        "预览的是指定工单，且队列符合优先规则。没有提交或修改其他工单。",
        codes=codes, cases=cases, queues=queues, pick=ticket)

    begin = r.choice([2,3,4])
    end = r.choice([8,9,10])
    add("excerpt", "拖动两个剪辑手柄", "音频截取",
        f"用鼠标拖动两个圆形手柄，把选区调整为第 {begin} 秒到第 {end} 秒，保留选区，不要导出。",
        "两个独立手柄均被真实拖到要求的秒数，导出按钮未触发。允许微调。",
        begin=begin,end=end,bars=[r.randrange(6,47) for _ in range(107)])

    staff = sample(["施畅","黄媛","熊飞","曾溪","宋森","曹秋"],4)
    weekdays = ["周一","周二","周三","周四","周五"]
    days = sorted(sample(weekdays,3),key=weekdays.index)
    jobs = sample(["开店","盘货","交接","闭店"])
    table = [sample(jobs) for _ in days]
    a,b = sample(range(4),2)
    day = index(days)
    add("rota", "交换两个班次", "值班安排",
        f"把{staff[a]}和{staff[b]}在{days[day]}的班次对调，其他排班保持不变。改完点一下核对排班。",
        "核对时 12 格均与期望一致。只交换同一天的两个班次，之后不能再改动。",
        staff=staff, days=days, jobs=jobs, table=table, shift=day, pair=[a,b])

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
