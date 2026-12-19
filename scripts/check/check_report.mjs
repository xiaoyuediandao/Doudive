// Offline interaction smoke test for the generated, first-party report.
// Provide just the DOM surface the renderer uses. No browser or network.
import fs from "node:fs";
import vm from "node:vm";
import assert from "node:assert/strict";

const page = fs.readFileSync(new URL("../../docs/benchmarks/index.html", import.meta.url),"utf8");
class Element {
  constructor(tag){ this.tag=tag; this.dataset={}; this.attributes={}; this.children=[]; this.value=""; this.textContent=""; this.style={setProperty:(key,value)=>{this.style[key]=value}} }
  append(...items){ this.children.push(...items) }
  add(tag){ const child=new Element(tag); this.append(child); return child }
  replaceChildren(...items){ this.children=items }
  setAttribute(key,value){this.attributes[key]=value}
  createTHead(){return this.add("thead")}
  createTBody(){return this.add("tbody")}
  insertRow(){return this.add("tr")}
  insertCell(){return this.add("td")}
  get text(){return this.textContent+this.children.map(c=>c.text).join(" ")}
}
const nodes=Object.fromEntries([...page.matchAll(/<(\w+) [^>]*?id="([^"]+)"/g)].map(([,tag,id])=>[id,new Element(tag)]));
nodes.data.textContent=page.match(/<script id="data" type="application\/json">(.+?)<\/script>/s)[1];
const {runs,handover,reorder,transcription,dispatch,timings,decisions,guides,handbooks,focus,paths,handoffs,media,catalog,venues,transfers,speech,controls,safari}=JSON.parse(nodes.data.textContent);
const document={createElement:tag=>new Element(tag),getElementById:id=>{
  assert.ok(nodes[id],"missing "+id);
  return nodes[id]
}};
const renderer=page.match(/<script>([^]*?)<\/script>/)[1];
vm.runInNewContext(renderer,{document},{timeout:1500});
assert.equal(nodes.tabs.children.length,4);
const rows=host=>host.children[0].children[1].children;
for(const filter of ["all","list","option","failed"]){
  nodes.controlTest.value=filter;
  nodes.controlTest.onchange();
  const sample=controls.filter(r=>filter==="all"||(filter==="failed"?r.outcome!=="pass":r.task.startsWith(filter==="option"?"async":"scroll")));
  assert.equal(rows(nodes.controlRows).length,sample.length);
  assert.equal(rows(nodes.controlStats).length,new Set(sample.map(r=>r.run.split("-")[0])).size);
  for(const el of [nodes.controlRows,nodes.controlStats,nodes.safariRows])assert.doesNotMatch(el.text,/NaN|undefined|null/);
}
assert.equal(rows(nodes.safariRows).length,safari.length);
assert.equal(rows(nodes.pathRuns).length,9);
assert.equal(nodes.pathStats.children.length,3);
assert.match(nodes.pathStats.text,/Skydive/);
assert.doesNotMatch(nodes.pathStats.text,/NaN|undefined/);
for(const filter of ["voice","recovery","interrupt","all","pair"]){
  nodes.pathCase.value=filter;
  nodes.pathCase.onchange();
  const members=paths.filter(r=>filter==="all"||(filter==="pair"?["updated","reference","baseline"].includes(r.group):r.group===filter));
  assert.ok(members.length);
  assert.equal(rows(nodes.pathRuns).length,members.length);
  assert.doesNotMatch(nodes.pathRuns.text,/NaN|undefined|null/);
}
assert.equal(rows(nodes.handoffRuns).length,handoffs.length);
assert.doesNotMatch(nodes.handoffNote.text,/NaN|undefined|null/);
for(const stage of ["initial","repeat"]){
 nodes.mediaStage.value=stage;
 nodes.mediaStage.onchange();
 assert.equal(rows(nodes.mediaRuns).length,media.filter(r=>r.stage===stage).length);
 assert.equal(nodes.mediaStats.children.length,2);
 assert.doesNotMatch(nodes.mediaStats.text,/NaN|undefined|null/);
}
for(const scope of ["pair","fault","extra","all","inventory"]){
  nodes.speechFilter.value=scope;
  nodes.speechFilter.onchange();
  const group=speech.filter(r=>scope==="all"||(scope==="pair"?["before","during"].includes(r.group):r.group===scope));
  const records=rows(nodes.speechRows);
  assert.equal(records.length,group.length);
  assert.doesNotMatch(nodes.speechStats.text,/NaN|undefined|null/);
  for(const [i,item] of group.entries()){
    const cells=records[i].children;
    assert.equal(cells[0].children[0].href,"events/"+item.id+".txt");
    assert.equal(cells[7].text==="通过",item.passed);
    assert.equal(cells[5].text,item.first_down||"—");
  }
}
for(const scope of ["all","venuehover","venuedate","venuevoice","unseen","paired","natural","cut","verb"]){
  nodes.venueFilter.value=scope;
  nodes.venueFilter.onchange();
  const standard=new Set(venues.filter(r=>r.stage==="venue143r").map(r=>r.mode+r.seed));
  const group=venues.filter(r=>scope==="all"||(scope==="paired"?standard.has(r.mode+r.seed):scope==="cut"?r.tail_test:scope==="verb"?r.verb_test:scope==="natural"?r.mode==="venuevoice"&&!r.tail_test&&!r.verb_test:scope==="unseen"?r.mode==="venuevoice"&&!r.tail_test&&!r.verb_test&&r.seed>=10000:r.mode===scope));
  assert.equal(rows(nodes.venueRows).length,group.length);
  assert.doesNotMatch(nodes.venueStats.text,/NaN|undefined|null/);
  for(const [i,item] of group.entries()){
    const cells=rows(nodes.venueRows)[i].children;
    assert.equal(cells[0].children[0].href,"events/"+item.id+".txt");
    assert.equal(cells[8].text==="通过",item.passed);
    assert.equal(cells[7].text,item.first_down||"—");
  }
}
for(const scope of ["all","extra","paired"]){
  nodes.catalogFilter.value=scope;
  nodes.catalogFilter.onchange();
  const standard=new Set(catalog.filter(r=>r.client==="Skydive").map(r=>r.seed));
  const group=catalog.filter(r=>scope==="all"||standard.has(r.seed)===(scope==="paired"));
  assert.equal(rows(nodes.catalogRows).length,group.length);
  assert.doesNotMatch(nodes.catalogStats.text,/NaN|undefined|null/);
  for(const [i,item] of group.entries()){
    const cells=rows(nodes.catalogRows)[i].children;
    assert.equal(cells[0].children[0].href,"events/"+item.id+".txt");
    assert.equal(cells[8].text==="通过",item.passed);
    assert.equal(cells[6].text,item.target);
  }
}
assert.equal(rows(nodes.cardRuns).length,handover.length);
assert.equal(nodes.cardStats.children.length,2);
for(const [i,r] of handover.entries()){
  const tr=rows(nodes.cardRuns)[i];
  assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
  assert.equal(tr.children[5].text,r.t_preview_s===null?"—":r.t_preview_s.toFixed(2));
  assert.equal(tr.children[6].text,r.passed?r.t_verified_s.toFixed(2):"—");
  if(r.kept)assert.ok(tr.children[7].text.includes(r.exact+"/7"));
  if(r.checks==="1111011")assert.ok(tr.children[7].text.includes("验收约定"));
}
assert.equal(nodes.orderStats.children.length,2);
assert.equal(rows(nodes.orderRuns).length,6);
for(const [i,r] of reorder.entries()){
  const tr=rows(nodes.orderRuns)[i];
  assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
  assert.equal(tr.children[1].text,r.initial);
  assert.equal(tr.children[3].text,String(r.drag_starts));
  assert.equal(tr.children[7].text,r.t_preview_s===null?"—":r.t_preview_s.toFixed(2));
  assert.equal(tr.children[8].text,r.passed?"全对":"未通过");
}
assert.equal(nodes.copyStats.children.length,2);
for(const mode of ["transcribevoice","transcribecancel","transcribe","all"]){
  nodes.transferMode.value=mode;
  nodes.transferMode.onchange();
  for(const state of ["all","failed","success"]){
    nodes.transferState.value=state;
    nodes.transferState.onchange();
    const expected=transfers.filter(r=>(mode==="all"||r.mode===mode)&&(state==="all"||r.passed===(state==="success")));
    const actual=rows(nodes.transferRows);
    assert.equal(actual.length,expected.length);
    for(const [i,row] of expected.entries()){
      const td=actual[i].children;
      assert.equal(td[0].children[0].href,"events/"+row.id+".txt");
      assert.equal(td[6].text,row.t_stop_s.toFixed(2));
      assert.equal(td[8].text==="通过",row.passed);
    }
  }
}
for(const [group,host] of [["comparison",nodes.copyRuns],["development",nodes.copyDev]]){
  const actual=rows(host);
  const expected=transcription.filter(r=>r.group===group);
  assert.equal(actual.length,expected.length);
  for(const [i,r] of expected.entries()){
    const tr=actual[i];
    assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
    assert.equal(tr.children[3].text,r.t_exact_s===null?"—":r.t_exact_s.toFixed(2));
    assert.equal(tr.children[6].text,r.t_checked_s===null?"—":r.t_checked_s.toFixed(2));
    if(!r.checks&&r.match==="111")assert.equal(tr.children[7].text,"写对未核对");
  }
}
for(const [i,key] of ["baseline","reference","updated"].entries()){
  const group=dispatch.filter(r=>r.group===key);
  assert.deepEqual(group.map(r=>r.pair),["A","B","C"]);
  const tr=rows(nodes.dispatchSummary)[i];
  const middle=k=>group.map(r=>r[k]).sort((a,b)=>a-b)[1];
  assert.equal(tr.children[1].text,String(group.reduce((s,r)=>s+r.correct,0))+"/24");
  assert.equal(tr.children[2].text,String(group.reduce((s,r)=>s+r.missed,0)));
  assert.equal(tr.children[3].text,middle("t_first_s").toFixed(3));
  assert.equal(tr.children[4].text,group.every(r=>r.passed)?middle("t_done_s").toFixed(3):"—");
  assert.equal(tr.children[5].text,group.every(r=>r.passed)?String(middle("median_ms")):"—");
}
for(const [dev,host] of [[false,nodes.dispatchRuns],[true,nodes.dispatchDev]]){
  const expected=dispatch.filter(r=>(r.group==="development")===dev);
  assert.equal(rows(host).length,expected.length);
  for(const [i,r] of expected.entries()){
    const tr=rows(host)[i];
    assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
    assert.equal(tr.children[2].text,r.t_done_s===null?"—":r.t_done_s.toFixed(3));
    for(let j=2;j<=8;j++)assert.equal(tr.children[j+2].text,String(r["target_"+j+"_ms"]??"—"));
  }
}
for(const id of ["dispatchSummary","dispatchRuns","dispatchDev","cardStats","cardRuns","orderStats","orderRuns","copyStats","copyRuns","copyDev"])assert.doesNotMatch(nodes[id].text,/NaN|undefined|null|Infinity/);
for(const key of ["all","films","power","all"]){
  nodes.cases.value=key;
  nodes.cases.onchange();
  const expected=decisions.filter(r=>r.group==="comparison"&&(key==="all"||r.case===key));
  assert.equal(rows(nodes.decisionRuns).length,expected.length);
  for(const tr of rows(nodes.decisionRuns)){
    const r=expected.find(r=>"events/"+r.id+".txt"===tr.children[0].children[0].href);
    assert.ok(r);
    assert.equal(tr.children[4].text,r.t_initial_s.toFixed(2));
    assert.equal(tr.children[5].text,r.t_preview_s.toFixed(2));
    assert.equal(tr.children[6].text,tr.children[7].text);
    assert.equal(tr.children[8].text,r.published?"是":"否");
    assert.equal(tr.children[9].text,r.passed?"全对":"未通过");
  }
  const other=decisions.filter(r=>r.group!=="comparison");
  assert.equal(rows(nodes.decisionDev).length,other.length);
  for(const [i,name] of ["Doudive","Skydive"].entries()){
    const times=expected.filter(r=>r.client===name).map(r=>r.t_preview_s).sort((a,b)=>a-b);
    const median=(times[Math.floor(times.length/2)]+times[Math.floor((times.length-1)/2)])/2;
    assert.ok(nodes.decStats.children[i].text.includes(median.toFixed(2)));
  }
}
assert.equal(rows(nodes.guideRuns).length,guides.length);
for(const tr of rows(nodes.guideRuns)){
  const r=guides.find(r=>"events/"+r.id+".txt"===tr.children[0].children[0].href);
  assert.ok(r);
  assert.equal(tr.children[1].text,r.target);
  assert.equal(tr.children[3].text,r.t_show_ms.toFixed(0));
  assert.equal(tr.children[4].text,r.t_clear_ms.toFixed(0));
  assert.equal(tr.children[5].text,r.max_error_pt===null?"—":r.max_error_pt.toFixed(1));
}
for(const id of ["decisionRuns","decisionDev","decStats","guideRuns"])assert.doesNotMatch(nodes[id].text,/NaN|undefined|null|Infinity/);
for(const source of ["archive","tickets"]){
 nodes.bookCase.value=source;
 nodes.bookCase.onchange();
 const expected=handbooks.filter(r=>r.source===source);
 const paired=expected.filter(r=>["skydive","pair","repeat"].includes(r.stage));
 assert.equal(rows(nodes.bookPair).length,paired.length);
 for(const tr of rows(nodes.bookPair)){
   const r=paired.find(r=>"events/"+r.id+".txt"===tr.children[0].children[0].href);
   assert.ok(r);
   assert.equal(tr.children[5].text,r.t_preview_s===null?"—":r.t_preview_s.toFixed(2));
 }
 for(const id of ["bookRuns","bookPair","bookTimes","bookSeries"])assert.doesNotMatch(nodes[id].text,/NaN|undefined|null|Infinity/);
 assert.equal(rows(nodes.bookRuns).length,expected.length);
 for(const [i,r] of expected.entries()){
   const tr=rows(nodes.bookRuns)[i];
   assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
   assert.equal(tr.children[3].text,r.correct+"/"+r.total);
   assert.equal(tr.children[7].text==="全对",r.passed);
 }
 for(const [i,stage] of [...new Set(expected.map(r=>r.stage))].entries()){
   const group=expected.filter(r=>r.stage===stage);
   const tr=rows(nodes.bookSeries)[i];
   assert.equal(tr.children[1].text,group.filter(r=>r.passed).length+"/"+group.length);
   assert.equal(tr.children[4].text==="—",group.some(r=>!r.passed));
 }
}
for(const group of ["noise","goal","mark","pause","window"]){
 nodes.focusCase.value=group;
 nodes.focusCase.onchange();
 for(const id of ["focusRuns","focusArchive"]){
   const data=focus.filter(r=>r.group===group&&(r.stage==="early")===(id==="focusArchive"));
   assert.equal(data.length,rows(nodes[id]).length);
   data.forEach((r,n)=>{
      const tr=rows(nodes[id])[n];
      assert.equal(tr.children.at(-1).text==="通过",r.passed);
      assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
   });
   assert.doesNotMatch(nodes[id].text,/undefined|null|NaN|Infinity/);
 }
}
const topics=new Set(nodes.tabs.children.map(b=>b.dataset.key));
assert.equal(rows(nodes.extra).length,runs.filter(r=>!topics.has(r.task)).length);
for(const b of nodes.tabs.children){
  b.onclick();
  assert.equal(nodes.tabs.children.filter(n=>n.attributes["aria-pressed"]==="true").length,1);
  assert.equal(b.attributes["aria-pressed"],"true");
  const records=runs.filter(r=>r.task===b.dataset.key && r.group==="comparison");
  assert.equal(rows(nodes.results).length,records.length);
  const latest=runs.filter(r=>r.group==="retest"&&r.task===b.dataset.key);
  assert.equal(nodes.retest.hidden,!latest.length);
  if(latest.length){
    assert.equal(rows(nodes.retestRuns).length,latest.length);
    assert.equal(nodes.retestStats.text.includes("存在未达标"),latest.some(r=>!r.final_pass));
    assert.doesNotMatch(nodes.retestStats.text,/NaN|undefined|null|Infinity/);
    for(const [i,r] of latest.entries()){
      const tr=rows(nodes.retestRuns)[i];
      assert.equal(tr.children[0].children[0].href,"events/"+r.id+".txt");
      assert.equal(tr.children[5].text,r.t_verified_s===null?"—":r.t_verified_s.toFixed(2));
    }
  }
  const phases=rows(nodes.durations);
  assert.equal(phases.length,latest.length+records.filter(r=>r.client==="Doudive").length+Math.min(3,runs.filter(r=>r.group==="development"&&r.task===b.dataset.key&&r.client==="Doudive").length));
  for(const tr of phases){
    const row=timings.find(t=>"events/"+t.id+".txt"===tr.children[0].children[0].href);
    assert.ok(row&&row.task===b.dataset.key);
    assert.equal(tr.children[2].text,String(row.first_n));
    assert.equal(tr.children[4].text,row.first_total_s===null?"—":row.first_total_s.toFixed(2));
  }
  assert.doesNotMatch(nodes.durations.text,/NaN|undefined|null|Infinity/);
  assert.equal(rows(nodes.steps).length,records.length);
  assert.ok(nodes.task.text.includes(b.text));
  for(const host of [nodes.results,nodes.experiments]){
    for(const tr of rows(host)){
      const link=tr.children[0].children[0].href;
      assert.ok(fs.existsSync(new URL("../../docs/benchmarks/"+link,import.meta.url)),link);
    }
  }
  for(const method of ["grade","verified"]){
    nodes.metric.value=method;
    nodes.metric.onchange();
    assert.ok(nodes.compare.text.includes(method==="grade"?"首次评分用时":"最终全对用时"));
    const incomplete=records.some(r=>!r.final_pass);
    assert.equal(nodes.compare.text.includes("未全对"),incomplete&&method==="verified");
    if(method==="verified" && incomplete)assert.ok(nodes.takeaway.text.includes("不比较达标速度"));
    for(const [i,client] of ["Doudive","Skydive"].entries()){
      const values=records.filter(r=>r.client===client).map(r=>method==="verified"?r.t_verified_s:r.t_grade_s).sort((a,b)=>a-b);
      const expected=values.every(Number.isFinite)?values[Math.trunc(values.length/2)].toFixed(2)+" 秒":"未全对";
      assert.equal(nodes.compare.children[6+5*i].text.trim(),expected);
    }
  }
  for(const style of ["delta","cumulative"]){
    nodes.timing.value=style;
    nodes.timing.onchange();
    for(const tr of rows(nodes.steps)){
      const link = tr.children[0].children[0].href;
      const run=records.find(r=>link==="events/"+r.id+".txt");
      assert.equal(tr.children.length,Math.floor(run.total/10)+1);
      for(let i=1;i<tr.children.length;i++){
        const curr=run["t_"+i*10+"_s"];
        const base=style==="delta"&&i>1?run["t_"+(i-1)*10+"_s"]:0;
        assert.equal(tr.children[i].text,curr===null||base===null?"—":(curr-base).toFixed(1));
      }
    }
  }
  for (const id of ["takeaway","results","steps","compare","experiments"])
    assert.doesNotMatch(nodes[id].text,/NaN|undefined|null|Infinity/);
  console.log(b.text, records.length, "comparison runs verified");
}
