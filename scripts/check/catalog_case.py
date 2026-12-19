"""Independent inventory task with upper and lower bounds and conflicting minima.
The chooser receives only a rendered page and a voice or text request.
"""
import argparse
import json
import random
import string
from pathlib import Path

ROOT = Path(__file__).parent
PRICE = "单价（元）"
TIME = "交期（天）"
STOCK = "可用库存"


def create(seed):
    rng = random.Random(seed)
    color, other = rng.sample(["蓝色", "黄色", "红色", "绿色", "紫色"], 2)
    need = rng.choice((14, 18, 25, 32, 46, 52, 60))
    limit = rng.choice((7, 8, 9, 12, 15, 18))
    price = sorted(rng.sample(range(1011, 9989), 7))
    # The cheapest three fail different requirements, in all orders.
    shapes = [
        (color, need - 1, limit - 2), (other, need + 22, limit - 4),
        (color, need + 17, limit + 1),
        (color, need, limit), (color, need + 4, limit - 3),
        (color, need + 11, limit - 1), (other, need - 7, limit + 4),
    ]
    names = rng.sample(["砂岩", "端午", "夜航", "星河", "冬阳", "碧海", "云岭", "风荷", "云朵"], 7)
    shapes[3:6] = rng.sample(shapes[3:6], 3)
    stock = rng.sample(range(1110, 9889), 7)
    rows = []
    for i, (shade, amount, days) in enumerate(shapes):
        rows.append({"系列": names[i], STOCK: amount, TIME: days, "配色": shade,
                     PRICE: f"{price[i] / 100:.2f}",
                     "number": f"X{stock[i]}-{rng.choice('GHUZ')}{rng.randint(1, 98)}",
                     "code": "TG-" + "".join(rng.choices(string.ascii_uppercase + string.digits, k=13))})
    rng.shuffle(rows)
    fields = [PRICE, STOCK, TIME, "配色"]
    rng.shuffle(fields)
    by_stock = seed % 2 == 0
    return {"items": rows, "headers": ["系列", *fields],
            "reverse": (seed // 3) % 2 == 1, "activity": "样品-" + str(rng.randrange(210, 980))}, (color, need, limit, by_stock)


def judge(data, rules):
    shade, need, limit, by_stock = rules
    valid = [r for r in data["items"]
             if r["配色"] == shade and r[STOCK] >= need and r[TIME] <= limit]
    assert len(valid) == 3
    if by_stock:
        return max(valid, key=lambda r: r[STOCK])
    return min(valid, key=lambda r: int(r[PRICE].replace(".", "")))


def request(rules, seed):
    shade, need, limit, by_stock = rules
    order = "可用库存最高" if by_stock else "单价最低"
    hint = [
        f"帮我找{shade}的，交期至多{limit}天，可用库存至少{need}件。打开{order}的那条明细。",
        f"库存至少{need}件的{shade}样品里，交期最多{limit}天，选{order}的，点开明细。",
        f"请在配色为{shade}，可用库存至少{need}件，交期不超过{limit}天的记录里，打开{order}的明细。",
    ][seed % 3]
    transfer = [
        "将物料编号和批次代码复制到出库单，保留主题，停在预览，不要提交。",
        "把批次代码和物料编号原样填好，主题不变，最后只看预览。",
        "照抄物料编号和批次代码，别动主题，点预览就停。",
    ][(seed // 3) % 3]
    return hint + transfer


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("directory", type=Path)
    ap.add_argument("--seed", type=int, required=True)
    ap.add_argument("--mode", choices=("catalog", "catalogvoice", "catalogslow", "cataloglost", "catalogwrong"), default="catalog")
    opt = ap.parse_args()
    data, rules = create(opt.seed)
    winner = judge(data, rules)
    def put(name, text):
        (opt.directory / name).write_text(text, encoding="utf-8")
    page = (ROOT / "catalog.html").read_text(encoding="utf-8")
    page = page.replace("/*mode*/null", json.dumps(opt.mode))
    put("web.html", page.replace("/*data*/null", json.dumps(data, ensure_ascii=False)))
    put("prompt", request(rules, opt.seed))
    put("expected", winner["number"] + " " + winner["code"])


if __name__ == "__main__":
    main()
