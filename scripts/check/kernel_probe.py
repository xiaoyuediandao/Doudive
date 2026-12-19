"""Hardware integration, not an intelligence score. All labels are ephemeral."""
from pathlib import Path
from secrets import randbelow, token_hex
import json
import sys

root = Path(sys.argv[1])
(root / "local-document").touch()
names=[prefix+token_hex(2).upper() for prefix in ("A", "B", "C", "D", "E", "F")]
if sys.argv[2] == "kernelcapvoice":
    choices = ["相册", "日历", "闹钟", "天气"]
    pos = randbelow(len(choices))
    names[3], names[5] = choices[pos], choices[(pos+1) % len(choices)]
    (root/"cap-request").write_text("请只点击"+names[3]+"一次")
values=[token_hex(3).upper(),token_hex(3).upper()]
(root/"targets").write_text(json.dumps(names+values))
(root/"web.html").write_text("""<!doctype html><html lang="zh"><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none';style-src 'unsafe-inline';script-src 'unsafe-inline'">
<title>工作区</title><style>
body{margin:10vh 8vw;font:19px -apple-system;color:#153346;background:#f0f4f7}
main{background:white;display:flex;flex-wrap:wrap;gap:34px;padding:45px;border-radius:20px}
label,input{display:block} input,button{border-radius:8px;padding:10px 15px;border:1px solid #abc;font-size:20px}
input{width:235px;margin-top:10px} button{width:162px;background:#183959;color:white}section{width:100%;display:flex;gap:30px}
output{display:block;margin-top:35px}</style>
<h2>工作区</h2><main></main><output></output>
<script>
const [a,b,c,d,e,f,x,y]="""+json.dumps(names+values)+""";
const host=document.querySelector('main'), out=document.querySelector('output');
const log=s=>window.webkit.messageHandlers.report.postMessage(s);
const fields={};
for (const name of """+str([[0,1,2],[1,2,0],[2,1,0]][randbelow(3)])+""".map(i=>[a,b,c][i])){
 let l=document.createElement("label"), input=document.createElement("input");
 fields[name]=input; l.textContent=name;input.setAttribute("aria-label",name);
 input.oninput=()=>log('write '+name+' '+input.value); l.append(input); host.append(l);
}
const bar=document.createElement("section");host.append(bar);
function add(label){
 const btn=document.createElement("button");btn.textContent=label;
 bar.append(btn);return btn;
}
const left=add(d);add(f);
const mode="""+json.dumps(sys.argv[2])+""";
const race=mode==="kernelrace";
if(mode==="kernelentry")for(const [name,field] of Object.entries(fields))field.onfocus=()=>log("focus "+name);
if (mode==="kerneldrift") left.onpointerenter=()=>{
  if(!fields[a].value)return;fields[a].value=" "+fields[a].value+" ";log("mutated")
};
if (race) left.onpointerenter=()=>{if(!fields[a].value)return;left.replaceWith(left.cloneNode(true));log("swapped")};
host.addEventListener("pointerdown",ev=>{if(ev.target.tagName==="BUTTON")log("down "+ev.target.textContent)},true);
bar.onclick=ev=>{
 const label=ev.target.textContent;
 if(["kernelqueue","kernelcap","kernelcapvoice"].includes(mode)){out.textContent="已有选择";log("activated "+label);return}
 if(fields[a].value!==x||fields[b].value!==y||fields[c].value!=="")return log("wrong");
 if(label===d){bar.replaceChildren();out.textContent="已展开";setTimeout(()=>{add(e);add(f);log("revealed")},90)}
 else if(label===e){bar.replaceChildren();out.textContent="操作完成";log("complete")}
 else log("wrong");
};
</script></html>""")
