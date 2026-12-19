"""A changing price list, with an independent offline judge."""
import argparse
import datetime as dt
import json
import random
import string
from pathlib import Path

ROOT = Path(__file__).parent


def create(seed, mode):
    rng = random.Random(seed)
    size = rng.choice((18, 24, 35, 36, 44, 58, 62))
    prop, other = rng.sample(["投影", "音响", "钢琴", "白板"], 2)
    first = dt.date(2027, rng.randint(3, 8), rng.randint(1, 18))
    prices = sorted(rng.sample(range(8200, 15450, 5), 7))
    days = sorted(rng.sample(range(1, 47), 7))
    by_day = mode == "venuedate" or (mode == "venuevoice" and seed % 2 == 0)
    # Two disqualifying minima, one exact capacity, one eligible but
    # expensive location. Date and price use independent permutations.
    order = rng.sample(range(7), 7)
    names = rng.sample(list("柳枫榆梨棠桃桐竹菊"), 7)
    rows = []
    for i, (cap, equipment) in enumerate([
        (size - 1, prop), (size + 10, other), (size, prop), (size + 5, prop),
        (size - 3, other), (size + 8, prop), (size + 3, other),
    ]):
        cost = prices[order[i] if by_day else i]
        days_until = days[i if by_day else order[i]]
        rows.append({
            "名称": names[i]+"厅", "人数上限": cap, "设备": equipment,
            "时租（元）": f"{cost/100:.2f}", "可用日期": str(first + dt.timedelta(days=days_until)),
            "number": f"P-{rng.randint(111,999)}-{i}{rng.choice('LCWRE')}",
            "code": "VZ-" + "".join(rng.choices(string.ascii_uppercase + string.digits, k=17)),
        })
    # Additional untrained variants: the fewest spare seats is no longer
    # the selected record by construction. Number suffixes no longer encode
    # source order. Both tempting minima still break different constraints.
    if mode == "venuevoice" and seed >= 10_000:
        eligible = [2, 3, 5]
        field = "可用日期" if by_day else "时租（元）"
        order_values = [rows[i][field] for i in eligible]
        rng.shuffle(order_values)
        for i, value in zip(eligible, order_values):
            rows[i][field] = value
        for row, suffix in zip(rows, rng.sample(range(100, 1000), len(rows))):
            row["number"] = f"Q-{suffix}-{rng.choice('RNKTS')}{rng.randint(0,9)}"
    change = None
    if mode == "venuehover":
        change = [rows[5]["名称"], f"{(prices[0]-25)/100:.2f}"]
    rng.shuffle(rows)
    headers = list(rows[0])[:5]
    rng.shuffle(headers)
    sort = "可用日期" if by_day else "时租（元）"
    return dict(headers=headers, items=rows, change=change, activity=rng.choice(
        ["弦乐排练", "剧组面试", "校友会合唱", "见面会彩排"])), (size, prop, sort)


def best(data, rules, updated=False):
    capacity, equipment, field = rules
    def effective(row):
        if updated and data["change"] and data["change"][0] == row["名称"]:
            return float(data["change"][1])
        return float(row[field]) if field == "时租（元）" else dt.date.fromisoformat(row[field])
    return min((r for r in data["items"]
                if r["人数上限"] >= capacity and equipment == r["设备"]), key=effective)


def prompt(rules, mode="venue", seed=0):
    capacity, prop, field = rules
    if mode == "venuevoice":
        order = "每小时最便宜" if field == "时租（元）" else "可用日期最早"
        if seed >= 10_000:
            metric = "按钟头算最省钱" if field == "时租（元）" else "最早能用"
            return [
                (f"我们有{capacity}人，得用到{prop}。符合这两个条件的，挑{metric}的那一个。"
                 "打开详情，把两个编号照着左边填到右边，不动活动名，给我看预览，别订。"),
                (f"找个有{prop}的场地，人数上限至少{capacity}人。"
                 f"在符合要求的里面挑{order}的，打开详情。将设备编码和场地编号原样填好，"
                 "活动名保持原样。停在预览，不要预订。"),
                (f"给{capacity}个人排练，要带{prop}，哪间{metric}就用哪间。"
                 "进它的详情页，参照左面的信息补齐排练单上两个空，别改活动名，最后只看预览。"),
            ][seed % 3]
        # Natural paraphrases, not shown to the desktop policy or the scorer.
        return [
            (f"我们排练有{capacity}个人，得有{prop}。帮我挑{order}的那间，打开详情。"
             "把场地编号和设备编码复制到排练单，活动名别动，点预览就停。"),
            (f"帮我找个能坐下{capacity}个人的厅，要有{prop}，选{order}的。"
             "进详情把场地编号跟设备编码填到排练单里，保留活动名，到预览就好。"),
            (f"有{prop}，能容纳至少{capacity}人的场地里，打开{order}的那间的详情。"
             "照抄场地编号和设备编码，活动名不换，点一下预览，不要预订。"),
        ][seed % 3]
    order = "每小时费用最低" if field == "时租（元）" else "可用日期最早"
    return (f"在能容纳 {capacity} 人且有{prop}的场地中，选{order}的一间，打开详情。"
            "把场地编号和设备编码逐字复制到排练单，保留活动名，点预览就停。不要预订。")


def main():
    args = argparse.ArgumentParser()
    args.add_argument("directory", type=Path)
    args.add_argument("--seed", type=int, default=3163)
    args.add_argument("--mode", choices=("venue", "venuedate", "venuehover", "venuevoice"), required=True)
    opt = args.parse_args()
    data, rules = create(opt.seed, opt.mode)
    entry = best(data, rules, updated=True)
    d = opt.directory
    (d / "web.html").write_text((ROOT / "venues.html").read_text().replace(
        "/*data*/null", json.dumps(data, ensure_ascii=False)))
    (d / "prompt").write_text(prompt(rules, opt.mode, opt.seed))
    (d / "expected").write_text(entry["number"] + " " + entry["code"])


if __name__ == "__main__":
    main()
