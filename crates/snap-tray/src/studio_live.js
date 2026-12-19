if (STUDIO_DATA.apiToken) {
  document.body.classList.add("live");
  $(".session").hidden=false;
  $("footer span:last-child").textContent="本机编辑 · 保存后应用配置，游标操作立即生效";
  const actions=$(".actions"), status=add(actions,"span","已连接");
  status.id="status";
  status.setAttribute("role","status");
  actions.prepend(status);
  const save=add(actions,"button","保存配置");
  save.id="save";
  save.title="Save Config";
  const close=add(actions,"button","关闭服务");
  close.id="close";
  const steps=add($(".session"),"div","","steps");
  const editor=document.createElement("div");
  $("#visual").after(editor);
  let busy=false, stopped=false, dirty=false, polling=false, version=0;
  function message(text,error=false) {
    status.textContent=text;
    status.classList.toggle("error",error);
  }
  markDirty=()=>{
    dirty=true;
    message("有未保存的更改");
  };
  const choices={...modes,PrimaryMonitor:"全屏 / 主显示器",CursorMonitor:"全屏 / 光标所在显示器",AllVirtualDesktop:"全屏 / 所有显示器"};
  function group(title) {
    const section=add(editor,"fieldset","");
    add(section,"legend",title);
    return add(section,"div","","fields");
  }
  function field(parent,title,value,change,options={}) {
    const label=add(parent,"label",title,options.wide ? "wide" : "");
    const input=add(label,options.list ? "select" : "input","");
    if (options.list) {
      for (const [id,name] of Object.entries(options.list)) add(input,"option",name).value=id;
    } else if (options.check) {
      input.type="checkbox";
      input.checked=value;
      label.classList.add("check");
      label.prepend(input);
    } else if (options.number) {
      input.type="number";
      input.min=options.mm ? 0 : 1;
      input.step=options.mm ? "any" : 1;
      input.required=!options.optional;
      if (options.optional) input.placeholder="不限";
    } else {
      input.required=!options.optional;
    }
    if (!options.check) input.value=value ?? "";
    input.oninput=()=>{
      markDirty();
      const next=options.check ? input.checked : options.number ? (input.value==="" ? null : Number(input.value)) : input.value;
      change(next);
    };
    return input;
  }
  const wide={wide:true}, num={number:true}, mm={number:true,mm:true};
  editProfile=p=>{
    editor.replaceChildren();
    const profile=group("截图设置");
    field(profile,"快捷键",p.hotkey,v=>{
      p.hotkey=v;
      buttons[selected].querySelector("kbd").textContent=v;
    },wide);
    field(profile,"截图方式",p.mode.FullScreen || p.mode,
      v=>p.mode=Object.hasOwn(modes,v) ? v : {FullScreen:v},{list:choices,wide:true});
    const w=p.word_sink, e=p.excel_sink, opt=config.image_optimization;
    if (w) {
      const word=group("Word / 每页布局");
      field(word,"每页行数",w.grid_rows_per_page,v=>w.grid_rows_per_page=v,num);
      field(word,"每页列数",w.grid_cols_per_page,v=>w.grid_cols_per_page=v,num);
      field(word,"图注模板",w.caption_template,v=>w.caption_template=v || null,{wide:true,optional:true});
      ["上","右","下","左"].forEach((side,i)=>
        field(word,side+"边距 (mm)",w.page_margins_mm[i],v=>w.page_margins_mm[i]=v,mm));
    }
    if (e) {
      const excel=group("Excel / 工作表布局");
      field(excel,"每表图片上限",e.max_images_per_sheet,v=>e.max_images_per_sheet=v,num);
      field(excel,"起始单元格",e.start_cell,v=>e.start_cell=v.trim().toUpperCase());
      field(excel,"跨行数",e.cell_span[0],v=>e.cell_span[0]=v,num);
      field(excel,"跨列数",e.cell_span[1],v=>e.cell_span[1]=v,num);
      const policy=Object.keys(e.step_policy)[0];
      const sizes={grid_cols:2,row_step:e.cell_span[0],col_step:e.cell_span[1],...e.step_policy[policy]};
      function stepsFor(kind) {
        while (excel.children.length>5) excel.lastChild.remove();
        const fields=kind==="Grid" ? ["grid_cols","row_step","col_step"] : [kind==="Down" ? "row_step" : "col_step"];
        const values=Object.fromEntries(fields.map(key=>[key,sizes[key]]));
        e.step_policy={[kind]:values};
        for (const key of fields) {
          const text={grid_cols:"网格列数",row_step:"向下步长",col_step:"向右步长"}[key];
          field(excel,text,values[key],v=>values[key]=sizes[key]=v,num);
        }
      }
      field(excel,"步进方式",policy,stepsFor,{list:{Down:"Down",Right:"Right",Grid:"Grid"}});
      stepsFor(policy);
    }
    const images=group("图像优化 / 所有工作流");
    field(images,"最长边 (px)",opt.max_long_edge_px,v=>opt.max_long_edge_px=v,{wide:true,number:true,optional:true});
    field(images,"不透明图片使用 RGB24",opt.strip_opaque_alpha_rgb24,v=>opt.strip_opaque_alpha_rgb24=v,{wide:true,check:true});
  };
  async function request(route,body) {
    const response=await fetch("/api/"+route,{
      method:body===undefined ? "GET" : "POST",
      headers:{"Content-Type":"application/json","X-SnapMatrix-Token":STUDIO_DATA.apiToken},
      body:JSON.stringify(body),cache:"no-store"
    });
    const result=await response.json();
    if (!response.ok) throw new Error(result.error || response.statusText);
    return result;
  }
  function update(result) {
    ({badge,nextSeq,previews,wordSlot,excelSlot}=result);
    $("#seq").textContent="NEXT "+String(nextSeq).padStart(4,"0");
    $("#badge").title=$("#badge").textContent=badge;
    if (!dirty) draw(config.profiles[selected],previews[selected]);
  }
  async function send(route,body) {
    if (busy || stopped) return;
    busy=true;
    version++;
    $("main").inert=true;
    save.disabled=close.disabled=true;
    try {
      const result=await request(route,body);
      if (route==="shutdown") {
        stopped=true;
        clearInterval(timer);
        message("本机服务已关闭");
        return;
      }
      if (route==="config") {
        config=result.config;
        dirty=false;
      }
      update(result);
      if (!dirty) select(selected);
      message(dirty ? "游标已更新，配置待保存" : route==="config" ? "配置已保存" : "游标已更新");
    } catch (err) {
      message(err.message,true);
    } finally {
      busy=false;
      $("main").inert=save.disabled=close.disabled=stopped;
    }
  }
  save.onclick=()=>{
    for (const input of editor.querySelectorAll("input")) if (!input.reportValidity()) return;
    send("config",config);
  };
  close.onclick=()=>{
    if (!dirty || confirm("放弃未保存的配置并关闭服务？")) send("shutdown",{});
  };
  for (const [action,name] of [["skip-word","跳过图位"],["next-page","下一页"],["skip-excel","跳过单元格"],["next-sheet","下一表"],["reset","重置序号"]]) {
    add(steps,"button",name).onclick=()=>send("cursor",{action});
  }
  const timer=setInterval(async()=>{
    if (busy || stopped || polling || document.hidden) return;
    polling=true;
    const check=version;
    try {
      const result=await request("state");
      if (version===check && (result.nextSeq!==nextSeq || result.badge!==badge)) {
        update(result);
        if (!dirty) select(selected);
      }
    } catch {
      if (version===check) message("无法连接本机服务",true);
    } finally { polling=false; }
  },2000);
}
