"""Generate a disposable, shuffled single-window navigation exercise.

Every page is created only after the prior event. There is no hidden
DOM with the remaining controls. One alternate layout is in English.
"""
import argparse
import json
from pathlib import Path
import random

SETS = {
    "zh": [
        ["素材库", "工作台", "草稿箱", "最近使用"],
        ["演示文稿", "团队相册", "历史记录", "会议录音"],
        ["全部标签", "收藏夹", "使用记录", "项目进度"],
        ["产品设计", "运营周报", "品牌宣传", "财务月报"],
        ["查看详情", "展开摘要", "切换视图", "查看来源"],
    ],
    "en": [
        ["Resources", "Dashboard", "My drafts", "Recent files"],
        ["Presentations", "Albums", "History", "Recordings"],
        ["Labels", "Favorites", "Analytics", "Projects"],
        ["Winter review", "Launch photos", "Fresh designs", "Marketing"],
        ["Show details", "Related files", "View summary", "Show source"],
    ],
}

HTML = """<!DOCTYPE html><meta charset="utf-8">
<title>Fieldnotes Library</title>
<style>
html{color:#26384c;background:#edf3f7;font:19px system-ui}
main{background:white;margin:12vh auto;padding:52px;max-width:920px;border-radius:18px}
nav{color:#59738c;font-weight:510}
h1{font:530 36px system-ui;margin:45px auto 36px}
section{display:grid;gap:22px;grid-template-columns:1fr 1fr;min-height:230px}
button{border:1px solid #acc1d3;background:#f7fafc;color:#1f3757;font:500 24px system-ui;border-radius:12px}
button:hover{background:#e7f2fd}
</style>
<main><nav></nav><h1></h1><section></section></main>
<script>
const pages=PAGES, waits=WAITS, expected=GOALS, ambig=AMBIG;
const record=v=>window.webkit.messageHandlers.report.postMessage(v);
const board=document.querySelector("section"), title=document.querySelector("h1");
let index=0;
function display(){
  document.querySelector("nav").textContent="Library    /    "+String(index+1).padStart(2,"0");
  title.textContent= index===0 ? "Fieldnotes" : expected[index-1];
  board.replaceChildren();
  if(index===pages.length){
    board.textContent="Library  ⋅  "+expected.join("  /  ");
    requestAnimationFrame(()=>record("complete "+index));
    return;
  }
  let list=pages[index].slice();
  if(ambig && index===2)list[list.findIndex(n=>n!==expected[index])]=expected[index];
  for (const name of list){
    const b=document.createElement("button");
    b.textContent=name;
    b.onpointerdown=e=>record("down "+index+" "+e.isTrusted+" "+name);
    b.onclick=e=>{
      record("pick "+index+" "+e.isTrusted+" "+name);
      if(ambig && index===2 || name!==expected[index] || !e.isTrusted){
        record("wrong "+index);
        return;
      }
      board.replaceChildren();
      title.textContent="⋯";
      setTimeout(()=>{index++;display()},waits[index]);
    };
    board.append(b);
  }
  requestAnimationFrame(()=>requestAnimationFrame(()=>record("ready "+index+" "+expected[index])));
}
display();
</script>"""


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("seed", type=int)
    parser.add_argument("--ambiguous", action="store_true")
    parser.add_argument("--voice", action="store_true")
    parser.add_argument("--misheard", action="store_true")
    args = parser.parse_args()
    args.voice = args.voice or args.misheard
    rng = random.Random(args.seed)
    lang = "zh" if args.seed % 2 or args.voice else "en"
    pages = SETS[lang]
    goals = [rng.choice(page) for page in pages]
    if args.misheard:
        mistakes = {"全部标签": "全部标千", "使用记录": "使用纪录", "收藏夹": "收藏家", "项目进度": "项目近度"}
        (args.directory / "misheard-step").write_text(mistakes[goals[2]])
    for page in pages:
        rng.shuffle(page)
    waits = [rng.randrange(85, 330) for _ in pages]
    html = HTML
    for key, value in [("PAGES", pages), ("WAITS", waits), ("GOALS", goals), ("AMBIG", args.ambiguous)]:
        html = html.replace(key, json.dumps(value, ensure_ascii=False))
    if lang == "en":
        prompt = "Click " + ", then click ".join(goals) + "."
    elif args.voice:
        prompt = "请先点击" + "，再点击".join(goals) + "。"
    else:
        prompt = "请依次点击" + "、".join("「" + label + "」" for label in goals) + "。"
    (args.directory / "prompt").write_text(prompt)
    (args.directory / "web.html").write_text(html)
    (args.directory / "pathway").write_text("\n".join(goals))


if __name__ == "__main__":
    main()
