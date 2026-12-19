// Synthetic desktop views, no screen recording or pointer injection.
// The same drawn controls are reused at desktop and window scale.
const fs=require('node:fs'), pw=require('playwright'), out=process.argv[2];
const scenes = [
    // x, y, width, height, rows, button size, correct index
    [129,363,699,356,1,37,5], [294,79,865,420,2,35,2],
    [335,302,757,333,1,41,1], [78,85,673,406,2,40,6],
    [165,203,890,442,1,34,3], [543,274,619,444,2,39,0],
    [215,98,705,318,1,38,4], [385,239,738,487,2,40,7]
];
const colors=['#396fa8','#126451','#676699','#2e516d'];
(async()=>{
    const browser=await pw.chromium.launch({headless:true,executablePath:process.env.CHROMIUM_PATH||pw.chromium.executablePath()});
    const samples=[];
    try{
        const page=await browser.newPage({offline:true,viewport:{width:1280,height:784}});
        for(const [i,[x,y,w,h,n,b,target]] of scenes.entries()){
            // The target is defined by appearance, never a label or ordinal.
            const ring=i%4>=2, count=n===1?7:8;
            const goal=ring?'请点选中间空心的圆形图标。':'请点选橙色菱形图标。';
            const buttons=Array.from({length:count},(_,j)=>{
                const color=(!ring&&j===target)?'#e27218':colors[(j+i)%colors.length];
                const style=ring?'border-radius:50%;border:5px solid '+color+';background:'+(j===target?'transparent':color)
                    :'transform:rotate(45deg);background:'+color;
                return '<button><i style="'+style+'"></i></button>';
            }).join('');
            const markup='<style>*{box-sizing:border-box}body{margin:0;background:#283848;color:#22374f;font:18px system-ui}main{position:absolute;border-radius:11px;background:#f6f8fb;display:grid;place-items:center;overflow:hidden}header{background:white;border-bottom:1px solid #d4dde3;position:absolute;top:0;left:0;width:100%;padding:13px 18px}section{display:grid;grid-template-columns:repeat('+count/n+',1fr);gap:26px;transform:translateY(18px)}button{display:grid;background:white;place-items:center;border:1px solid #cbd6dd;border-radius:9px;height:'+b+'px;width:'+b+'px}i{display:block;width:18px;height:18px}</style>'+
                '<main style="top:'+y+'px;left:'+x+'px;width:'+w+'px;height:'+h+'px"><header>绘图</header><section>'+buttons+'</section></main>';
            await page.setContent(markup);
            const full=await page.screenshot({quality:76,type:'jpeg'});
            const raw=await page.locator('button').evaluateAll(nodes=>nodes.map(el=>el.getBoundingClientRect().toJSON()));
            const windowImage=await page.locator('main').screenshot({quality:76,type:'jpeg'});
            const order=['desktop','bounds','window'];
            for(let j=0;j<3;j++){
                const method=order[(i+j)%order.length];
                const local=method==='window', visible=method==='bounds', id='p'+i+'-'+method;
                const [l,t,width,height]=local?[x,y,w,h]:[0,0,1280,784];
                const boxes=raw.map((r,k)=>({
                    x:(r.x-l+b/2)*1000/width, y:(r.y-t+b/2)*1000/height,
                    hw:b*500/width,hh:b*500/height,anchor:visible?'e'+(k+1):'__'
                }));
                const ax=visible?boxes.map(o=>o.anchor+' Button "" @('+Math.round(o.x)+','+Math.round(o.y)+')').join('\n')+
                    '\n无文字的按钮按图像找对应中心，gui_click 的 target 只写当前 id。':'';
                samples.push({id,note:'用户指令：只操作当前窗口。'+goal+'点击后停止。\n[AX_TREE app="绘图"]\n'+ax,boxes,correct:target});
                fs.writeFileSync(out+'/'+id+'.jpg',local?windowImage:full);
            }
        }
    }finally{await browser.close()}
    fs.writeFileSync(out+'/set.json',JSON.stringify(samples,null,1)+'\n');
})();

