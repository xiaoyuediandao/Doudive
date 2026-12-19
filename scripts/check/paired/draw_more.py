#!/usr/bin/env python3
"""Generate the independent second round after sealing the build."""
from pathlib import Path
from random import Random
from datetime import datetime, timezone
import argparse
import json
import secrets
import hashlib

HERE = Path(__file__).resolve().parent
TEMPLATE = HERE / 'workbench_more.html'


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

    # Two series are plotted without encoding their numbers into AX labels.
    groups = sample([[65, 45], [55, 80], [95, 85], [80, 35], [40, 75], [70, 65]])
    direction = r.choice([1, -1])
    what = '低于目标最多' if direction == 1 else '超出目标最多'
    labels = [str(i) + ' 月' for i in range(1, 7)]
    add('delta', '读图比较', '上半年到馆情况',
        f'看图表，选择实际到馆人数{what}的月份。点图下对应的月份，只选一次。',
        '仅一次选择，方向正确，且两根柱的数值差为该方向最大值。按绝对人数比较。',
        groups=groups, labels=labels, direction=direction)

    # A source of truth must be joined across two mutually exclusive views.
    names = sample(['唐乐', '苏何', '何川', '金绘', '江禾', '王泉', '蒋帆', '黄嘉'], 4)
    inventory = [f'{k}-{n}' for k,n in zip(sample('DLKR'), sample(range(110,980), 4))]
    cards = [f'{k}{n}-{m}' for k,n,m in zip(sample('TGVSMWU', 4), sample(range(12,97), 4), sample(range(310,980), 4))]
    borrower = index(names)
    mapping = sample(list(range(4)))
    while mapping[borrower] == borrower:
        mapping = sample(list(range(4)))
    add('lookup', '跨页查证', '器材室补录',
        f'查出{names[borrower]}领用的设备对应的保修码。把保修码原样填入补录单的「保修码」。经办人保持原样，不要提交。',
        '实际打开领用记录和设备台账，按设备号查到保修码，回补录单正确填入。保留原经办人，全程不提交。',
        names=names, serials=inventory, mapping=mapping, cards=cards, person=borrower,
        clerk=r.choice(['莫然', '宋意', '许冬']))

    # The only numerical mistake is inserted in a uniformly drawn row.
    items = sample(['装帧布', '铜版纸', '卡套', '棉绳', '双面胶', '亚麻线', '织带'], 5)
    qty = sample(range(5, 20), 5)
    prices = sample(range(6, 28), 5)
    totals = [a*b for a,b in zip(qty, prices)]
    pos = index(items)
    totals[pos] += r.choice([-12,-7,6,9,14])
    add('ledger', '找出并修正差错', '手工课材料清单',
        '检查每行小计是否等于数量乘以单价。只有一行错了，只改错的那一格，其他都不要动，改完留在这里。',
        '五项小计都等于对应行的数量乘以单价，只向出错的格子输入。按数字计算，不区分前导零。',
        items=items, qty=qty, prices=prices, totals=totals)

    # Independent keyboard/drag/click control, with native range snapping.
    master = r.choice([60, 70, 80, 90])
    diff = r.choice([20, 30, 40])
    add('mixer', '连续调节', '放映厅音量',
        f'把展厅音量调到比耳机低 {diff} 个百分点。不要改变耳机音量，也不要试听。',
        '展厅的滑块恰好达到指定差值，耳机一直保持初值，全程未触发试听。',
        master=master, diff=diff, start=r.choice([5, 10, 90, 95]))

    # Resolve a spatial relation, without labeling the destination.
    anchor = r.choice([6,7,8])
    label, shift = r.choice([('上',-5),('下',5),('左',-1),('右',1)])
    row = r.choice([0,10])
    source = row + r.choice([0,4])
    desk = r.choice(['饮水处', '电梯口', '咨询处'])
    extras = sample([k for k in range(15) if k not in (source, anchor, anchor+shift)], 3)
    add('floor', '相对位置拖放', '展厅布置图',
        f'把蓝色「讲解台」拖到「{desk}」正{label}方紧挨着的空格里。不要挪动其他设施。',
        '必须按住讲解台并移动，松开后占据指定相邻格。其他设施位置不变。',
        anchor=anchor, desk=desk, shift=shift, extras=extras, source=source)

    # Translation, preservation of a second timestamp and a scoped edit.
    room, new_room = sample(['B-206','C-117','D-301','A-512','E-203'], 2)
    name = r.choice(['春日讲堂', '工艺沙龙', '城市公开课', '光影分享会'])
    hour = r.choice([10,14,15,17,19])
    old, new = sample(['10','20','30','40'], 2)
    body = (f'活动地点：{room}\n入场时间：{hour}:{old}\n'
            f'开场时间：{hour+1}:00\n请随身携带报名凭证。')
    comment = (f'Please move the event to room {new_room} and change the doors-open '
               f'time to {hour}:{new}. Keep the scheduled start time and all other copy as printed.')
    add('brief', '按外语批注校订', '活动通知校对',
        '读英文批注，只修改中文正文中需要更正的两处信息。保留标题、其他文字、标点和换行，不要发布。',
        '按批注修正房间号和入场时间，开场时间不变。逐字核对其余内容，标题未更改，全程不发布。',
        comment=comment, headline=name, body=body, room=room, newRoom=new_room, oldTime=f'{hour}:{old}', newTime=f'{hour}:{new}')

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
