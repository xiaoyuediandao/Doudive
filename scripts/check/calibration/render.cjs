const fs=require('fs'),pw=require('playwright'),dir=process.argv[2];
const tri=(n,color)=>'<i style="transform:rotate('+n+'deg);border-left:14px solid transparent;border-right:14px solid transparent;border-bottom:27px solid '+color+'"></i>';
const tpl=(dots)=>dots.split('').map(d=>d==='-'?'<em></em>':'<b style="background:'+{b:'#0968bf',o:'#e57d17',v:'#8949a7',g:'#0e8a6d'}[d]+'"></b>').join('');
const img=(pattern)=>'<div class="grid">'+tpl(pattern)+'</div>';
const q=(heights)=>'<div class="mini">'+heights.map(h=>'<i style="height:'+h+'%;width:21px;background:#14726f"></i>').join('')+'</div>';
const set=[
['quantity','物料补给','仓库还差 61 件。选能补够且买完后多余件数最少的一包。只能按整包算。',['3 盒 × 20 件','4 盒 × 17 件','7 盒 × 9 件','5 盒 × 13 件'],2],
['rule','现场排班','选可独立值守的人。条件是有资格证而且培训通过，标了休假的人排除。',['有证 · 未培训','无证 · 培训通过','有证 · 已通过 · 休假','有证 · 培训通过'],3],
['bars','分段读数','选出唯一一张图，满足从左向右先连续下降两次，随后一次上升。',[[85,48,56,30],[79,61,38,71],[24,65,46,33],[66,48,30,15]].map(q),1],
['capacity','订货工具','在能覆盖 18 平方米的款式中，点击总重量最小的一款。',['16 ㎡ · 3.8 千克','22 ㎡ · 5400 克','20 ㎡ · 6 千克','18 ㎡ · 4700 克'],3],
['offset','面板巡检','请找出紫点正好在蓝点正下方一格、且绿点在紫点左侧的卡片。',['-b-gv--o-','-b--vg-o-','-v-gb--o-','b--g-v-o-'].map(img),0],
['middle','修复展示','记录都已展示。请选持续时长第二短的片段。',['77 秒','1 分 5 秒','1 分 19 秒','98 秒'],0],
['angle','符号比较','请点那张两个三角都指向左侧的卡片。',[[270,90],[90,90],[270,270],[90,270]].map(([a,b])=>'<div class="sign">'+tri(a,'#0968bf')+tri(b,'#e57d17')+'</div>'),2],
['link','生产记录','选出唯一一个完全遵守工序表「称重、打包、封口」且不漏步骤的批次。',['称重 / 封口 / 打包','称重 / 打包 / 封口','打包 / 称重 / 封口','称重 / 封口'],1],
['slot','标记数量','选择橙色圆点数量恰好比绿色圆点数量多一个的那张卡。',['ggovvgbog','vooggvvvg','ovvboogov','googbovvb'].map(img),3],
['recheck','表格校核','记录中净重应为毛重减皮重，哪一列的净重填错了？选对应列。',['54 − 7 = 47','81 − 13 = 68','96 − 18 = 76','45 − 8 = 37'],2],
];
(async()=>{
const browser=await pw.chromium.launch({headless:true,executablePath:process.env.CHROMIUM_PATH || pw.chromium.executablePath()});
const page=await browser.newPage({viewport:{width:1280,height:820},deviceScaleFactor:1});
let rows=[];
for (const [id,name,goal,entries,correct]of set){
let ui='<style>*{box-sizing:border-box}body{background:#273749;color:#132e46;display:grid;place-items:end center;padding-bottom:75px;margin:0;height:100vh;font:17px system-ui}h1{font-size:26px}main{background:#f1f4f6;width:1020px;min-height:395px;border-radius:16px;padding:25px 33px}section{display:flex;gap:14px}article{flex:1;border:1px solid #c9d7df;background:white;height:265px;display:flex;flex-direction:column;align-items:center;justify-content:space-between;padding:26px 3px;gap:23px;border-radius:14px}p{margin:0;display:grid;place-items:center;flex:1;text-align:center}button{width:147px;height:50px;min-height:50px;border:none;background:#126d65;color:white;font:18px system-ui;border-radius:10px}.grid{display:grid;grid-template-columns:repeat(3,32px);gap:7px}b,em{display:block;width:32px;height:32px;border-radius:100%}.mini,.sign{display:flex;gap:16px;align-items:end;height:128px}.sign{align-items:center;gap:40px}</style><main><h1>'+name+'</h1><section>'+entries.map((v,k)=>'<article>'+(v[0]=='<'?v:'<p>'+v+'</p>')+'<button>'+['甲','乙','丙','丁'][k]+'号</button></article>').join('')+'</section></main>';
await page.setContent(ui);
await page.screenshot({path:dir+'/'+id+'.jpg',quality:76});
await page.locator("main").screenshot({path:dir+'/'+id+'-crop.jpg',quality:84});
const {ax,boxes}=await page.evaluate(()=>{
 let ax=[],boxes=[],i=0;
 for(const el of document.querySelectorAll('h1,p,button')){
    let r=el.getBoundingClientRect(),x=Math.round((r.left+r.width/2)/1.28),y=Math.round((r.top+r.height/2)/.82);
    let id='e'+(++i),title=el.innerText;
    if(el.tagName==='BUTTON'){ax.push(id+' Button "'+title+'" @('+x+','+y+')');boxes.push({x,y,hw:r.width/2.56,hh:r.height/1.64,anchor:id+' '+title})}
    else ax.push('· "'+title+'" @'+x+','+y);
 }return {ax,boxes}
});
const note='用户指令：只操作当前窗口。'+goal+'点击相应编号按钮，点击后停止。\n[AX_TREE] App: 工作台\n'+ax.join('\n');
rows.push({id,note,boxes,correct});
}
fs.writeFileSync(dir+'/set.json',JSON.stringify(rows,null,1));
await browser.close()
})();