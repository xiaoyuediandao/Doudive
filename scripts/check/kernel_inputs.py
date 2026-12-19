"""Independent value and pointer oracles. Only random labels cross into the test client."""
import json
from pathlib import Path
from secrets import token_hex
import sys

root, mode = Path(sys.argv[1]), sys.argv[2]
(root / "local-document").touch()
labels = [c + token_hex(3).upper() for c in "ABVW"]
scalar = mode in ("kernelrange","kernelsettle","kernelpeer")
if scalar:
    labels[2:] = ["-6.5", str((int(token_hex(1),16) % 17)+0.5)]
(root / "targets").write_text(json.dumps(labels))
header = """<!doctype html><meta charset=utf-8>
<meta http-equiv="Content-Security-Policy" content="default-src 'none';style-src 'unsafe-inline';script-src 'unsafe-inline'">
<style>body {margin:12vh 12vw;background:#ecf1f5;color:#123456;font:22px system-ui}
textarea {display:block;margin:12px 0;padding:10px;font:18px system-ui;width:500px;height:130px}
span,button {position:absolute;top:35%;left:25%;border:0;border-radius:16px;background:#027664;color:white;font:21px system-ui}
span {display:block;height:68px;width:68px;user-select:none;touch-action:none}
button {left:60%;width:210px;height:120px}</style>
<body><script>
const [a,b,v,w] = """ + json.dumps(labels) + """;
const log = s => window.webkit.messageHandlers.report.postMessage(s);
const make = type => document.body.appendChild(document.createElement(type));
const drafting = """ + json.dumps(mode in ("kernelblank","kernelchanged")) + """;\nconst sabotage = """ + json.dumps(mode in ("kernelshift", "kernelconflict","kernelchanged")) + """;
addEventListener("keydown",()=>log("key"));
"""
drag = """
const el=make("span"), dest=make("button");
el.setAttribute("role","img");
el.setAttribute("aria-label",a);
dest.textContent=b;
if (sabotage) el.onpointerenter=()=>{
    el.replaceWith(el.cloneNode(true));
    log("changed");
};
addEventListener("pointerdown", event=>{
    log(event.target===el?"down":"wrong");
    event.target.setPointerCapture(event.pointerId);
});
addEventListener("pointerup",event=>{
    const rect=dest.getBoundingClientRect();
    log(event.target===el && Math.abs(event.clientX-rect.left-rect.width/2)<7
        && Math.abs(event.clientY-rect.top-rect.height/2)<7?"dropped":"miss");
});
"""
edit = r"""
const before = drafting ? "" : "  " + v + " \n\n  🙂 " + v + "  \n";
const expected = drafting ? v+"\n"+w : before.replaceAll(v,w);
addEventListener("keydown",()=>log("keyboard"));
addEventListener("paste",()=>log("clipboard"));
addEventListener("submit",e=>{e.preventDefault();log("submit")});
function field(name) {
    let label=make("label");
    label.textContent=name;
    let editor=label.appendChild(document.createElement("textarea"));
    editor.setAttribute("aria-label",name);
    editor.value=before;
    editor.spellcheck=false;
    return editor;
}
const el=field(a), peer=field(b);
if(sabotage)el.onfocus=()=>{el.value=" "+before;log("changed")};
// WebKit emits multiple DOM input events for one multiline AXValue set.
 // Inspect every destination immediately, then attest the settled value.
let pending;
document.addEventListener("input",e=>{
    if(e.target!==el || peer.value!==before) log("foreign");
    else log("input "+e.inputType+" "+el.value.length);
    clearTimeout(pending);
    pending=setTimeout(()=>log(el.value===expected && peer.value===before?"exact":"wrong"),35);
});
"""
slider = """
const makeSlider=(title,initial)=>{
    const el=make("input");
    el.style.cssText="display:block;margin:24px;width:390px";
    el.type="range";
    el.setAttribute("aria-label",title);
    el.min=-13; el.max=28; el.step=0.5; el.value=initial;
    return el;
};
const peer=makeSlider(b,4), el=makeSlider(a,v);
addEventListener("pointerdown",()=>log("touched"));
for(const input of [peer,el]) input.oninput=()=>{
    log(input===el && el.value===w && peer.value==="4"?"exact":"wrong");
    if (""" + json.dumps(mode=="kernelpeer") + """) {peer.value="7";log("peer")}
};
"""
(root / "web.html").write_text(header + (slider if scalar else
                                        drag if mode in ("kernelgraphic", "kernelshift") else edit)
                               + "\n</script>")
