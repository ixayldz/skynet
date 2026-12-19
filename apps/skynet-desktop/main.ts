type Model = { id:string, label:string, recommended:boolean, providers?:Record<string,string> };
type Vendor = { id:string, name:string, regions:string[], default_region:string, needs_key:boolean, models:Model[] };
type Settings = Record<string,string|number|boolean>;
type Payload = Record<string,unknown>;
type Host = {
    core:{invoke:(command:string,args?:Payload)=>Promise<any>},
    event:{listen:(event:string,handler:(e:{payload:any})=>void)=>Promise<unknown>}
};
const host = (window as Window & {__TAURI__?:Host}).__TAURI__;
const {messages,vendors} = JSON.parse(document.querySelector("#data")!.textContent!);
const headerBar = document.querySelector("header")!;
const nav = document.querySelector("nav")!;
const area = document.querySelector("section")!;
const statusBar = document.querySelector("footer")!;
const dialog = document.querySelector("dialog")!;
let catalog:Vendor[] = vendors;
let commands:string[] = [];
let settings:Settings = host ? {} : {
    language:"tr", push_to_talk:"", private_mode:false, private_app:"", image_policy:"auto",
    confirmations:true, risk_threshold:0.5, pointer_tolerance:"normal", max_turns:10, max_actions:20,
    tts_enabled:false, planner:"", decider:""
};
let lang = "tr", page = "panel", tab = "general", role = "planner", mode = "dry-run";
let step = 0, accepted = false, task = "", privacy = "", generation = 0;
let updates:string[] = [];
let riskLimit = Number(settings.risk_threshold);
const t = (id:string):string => messages[lang][id] ?? id;
const can = (command:string) => !!host && commands.includes(command);
const report = (key:string) => statusBar.textContent = t(key);

function el<K extends keyof HTMLElementTagNameMap>(tag:K, text="", cls="") {
    const node = document.createElement(tag);
    node.textContent = text;
    node.className = cls;
    return node;
}
function row(...items:HTMLElement[]) {
    const box = el("div","","row");
    box.append(...items);
    return box;
}
function button(id:string, action:(()=>unknown)|null, enabled=action!==null, cls="") {
    const b = el("button",t(id),cls);
    b.disabled = !enabled;
    if (!enabled) b.title = t("unavailable");
    if (!action) b.setAttribute("aria-description",t("unavailable"));
    b.onclick = action;
    return b;
}
function choose(id:string, keys:string[], value:string, change:(value:string)=>void, labels=keys.map(t)) {
    const select = el("select");
    select.setAttribute("aria-label",t(id));
    keys.forEach((key,i)=>select.add(new Option(labels[i],key)));
    select.value = value;
    select.onchange = ()=>change(select.value);
    return select;
}
function label(id:string, control:HTMLElement) {
    const wrap = el("label",t(id));
    wrap.append(control);
    return wrap;
}
async function call(command:string, args:Payload={}, done:(data:any)=>void=()=>report("saved")) {
    if (!can(command)) return report("unavailable");
    try {
        const data = await host!.core.invoke(command,args);
        if (data === false) return report("failed");
        done(data);
    } catch { report("failed"); } // Never reflect provider errors or keys.
}
function field(id:string, choices?:string[]) {
    const value = settings[id];
    const input = el("input");
    if (choices) {
        const select = choose(id,choices,String(value),v=>{
            settings[id] = v;
            if (id === "language") { lang = locale(v); render(); }
        });
        select.disabled = value === undefined;
        return label(id,select);
    }
    input.disabled = value === undefined || (id === "confirmations" && value === true);
    if (typeof value === "boolean" || id === "startup" || id === "confirmations") {
        input.type = "checkbox";
        input.checked = !!value;
        input.onchange = ()=>settings[id] = input.checked;
        const wrap = el("label");
        wrap.append(input," "+t(id));
        return wrap;
    }
    input.type = typeof value === "number" ? "number" : "text";
    if (id === "risk_threshold") { input.step = "any"; input.min = "0"; input.max = String(riskLimit); }
    input.value = String(value ?? "");
    input.oninput = ()=>settings[id] = input.type === "number" ? input.valueAsNumber : input.value;
    return label(id,input);
}
function save() {
    return button("save",()=>{
        if (area.querySelector("[data-model-required]")) return report("fetch");
        const limit = Number(settings.risk_threshold);
        if (!(limit >= 0 && limit <= riskLimit)) return report("tighten");
        void call("save_settings",{settings},()=>{ riskLimit = limit; render(); report("saved"); });
    },can("save_settings"),"primary");
}
const liveModels = new Map<string,Model[]>();
function modelPicker() {
    const box = el("div");
    const selected = String(settings[role] ?? "");
    let vendor = catalog.find(v=>selected.startsWith(v.id+":")) ?? catalog[0];
    if (!vendor) return el("p",t("unavailable"));
    const cacheKey = (r:string)=>JSON.stringify([vendor.id,r]);
    const models = (r:string)=>[...vendor.models,...(liveModels.get(cacheKey(r)) ?? [])];
    let region = vendor.regions.find(r=>models(r).some(m=>m.providers?.[r] === selected)) ?? vendor.default_region;
    const recommended = ()=>vendor.models.find(m=>m.recommended) ?? vendor.models[0];
    let model:Model|undefined = models(region).find(m=>m.providers?.[region] === selected
        || selected === vendor.id+":"+m.id) ?? recommended();

    function draw() {
        const choices = models(region);
        box.toggleAttribute("data-model-required",!model);
        const provider = model?.providers?.[region] ?? (model ? vendor.id+":"+model.id : "");
        function update(next:Model|undefined) {
            model = next;
            if (model) settings[role] = model.providers?.[region] ?? vendor.id+":"+model.id;
            draw();
        }
        const pickVendor = choose("vendor",catalog.map(v=>v.id),vendor.id,id=>{
            vendor = catalog.find(v=>v.id===id)!;
            region = vendor.default_region;
            update(recommended());
        },catalog.map(v=>v.name));
        box.replaceChildren(label("vendor",pickVendor));
        if (vendor.regions.length>1) box.append(label("region",choose("region",vendor.regions,region,r=>{
            region=r;
            update(models(region).find(m=>m.id===model?.id) ?? recommended());
        })));
        if (choices.length) {
            const pickModel = choose("model",choices.map(m=>m.id),model?.id ?? "",id=>{
                update(choices.find(m=>m.id===id));
            },choices.map(m=>m.label+(m.recommended?" ★":"")));
            box.append(label("model",pickModel));
            if (provider && settings[role] !== provider) box.append(button("current",()=>update(model)));
        } else box.append(el("p",t(vendor.list_models ? "fetch":"missing")));
        if (vendor.needs_key) {
            const key = el("input");
            key.type = "password";
            key.autocomplete = "off";
            key.disabled = !can("save_key");
            box.append(label("key",key),button("store",()=>{
                if (key.value.trim()) void call("save_key",{provider:vendor.id,key:key.value});
                key.value = "";
            },can("save_key")));
        }
        const live = button("live",async ()=>{
            live.disabled = true;
            live.textContent = t("loading");
            await call("list_models",{provider:vendor.id,region},(result:Model[])=>{
                if (!live.isConnected) return;
                const extra = result.filter(m=>m.providers?.[region] && !vendor.models.some(v=>v.id===m.id));
                liveModels.set(cacheKey(region),extra);
                model = models(region).find(m=>m.id===model?.id) ?? recommended();
                draw();
                if (!result.length) report("empty");
            });
            live.disabled = false;
            live.textContent = t("live");
        },vendor.list_models && can("list_models"));
        box.append(row(button("test",()=>call("test_model",{provider},()=>report("passed")),
            !!provider && can("test_model")),live));
    }
    draw();
    return box;
}
function policyEditor() {
    const box = el("details");
    box.append(el("summary",t("editPolicy")),el("p",t("policyLimits")));
    const editor = el("textarea"), confirm = el("input");
    editor.rows = 14;
    editor.spellcheck = false;
    editor.setAttribute("aria-label",t("editPolicy"));
    confirm.type = "checkbox";
    editor.oninput = ()=>{ confirm.checked = false; };
    type DocumentState = {text:string,exists:boolean};
    let original:DocumentState|undefined;
    const savePolicy = button("savePolicy",async ()=>{
        if (!original || !confirm.checked) return report("confirmPolicy");
        const text = editor.value;
        editor.disabled = savePolicy.disabled = true;
        confirm.checked = false;
        await call("save_policy",{original,text,confirmed:true},()=>{
            original = {text,exists:true};
            report("saved");
        });
        editor.disabled = savePolicy.disabled = false;
    },can("save_policy"));
    box.ontoggle = ()=>{
        if (!box.open || original) return;
        box.ontoggle = null;
        void call("get_policy",{},(doc:DocumentState)=>{
            original = doc;
            editor.value = doc.text;
            box.append(editor,label("confirmPolicy",confirm),savePolicy);
        });
    };
    return box;
}

function localPath(id:"logs"|"policy") {
    const input = el("input");
    input.readOnly = true;
    const copy = button("copyPath",async ()=>{
        input.select();
        try {
            await navigator.clipboard.writeText(input.value);
            report("copied");
        } catch { report("manualCopy"); }
    });
    copy.disabled = true;
    if (can("local_paths")) {
        void call("local_paths",{},(paths:Record<"logs"|"policy",string>)=>{
            input.value = paths[id];
            copy.disabled = !input.value;
        });
    } else input.placeholder = t("unavailable");
    return row(label(id,input),copy);
}

function tokenEditor() {
    const token = el("input"), confirm = el("input");
    token.type = "password";
    token.autocomplete = "off";
    confirm.type = "checkbox";
    token.disabled = confirm.disabled = !can("save_mcp_token");
    token.oninput = ()=>{ confirm.checked = false; };
    const saveToken = button("token",async ()=>{
        if (!/^[!-~]{16,}$/.test(token.value)) return report("tokenFormat");
        if (!confirm.checked) return report("confirmToken");
        saveToken.disabled = true;
        const pending = call("save_mcp_token",{token:token.value,confirmed:true});
        token.value = "";
        confirm.checked = false;
        await pending;
        saveToken.disabled = false;
    },can("save_mcp_token"));
    return row(label("newToken",token),label("confirmToken",confirm),saveToken);
}

function settingsView() {
    area.append(choose("tab",["general","models","privacy","safety","recipes","advanced"],tab,v=>{tab=v;render()}));
    switch(tab) {
        case "general": area.append(field("language",["auto","tr","en"]),field("push_to_talk"),field("startup"),button("setup",()=>go("setup"))); break;
        case "models":
            area.append(label("role",choose("role",["planner","decider","stt","tts"],role,v=>{role=v;render()})));
            if (role==="decider") {
                const local = el("input");
                local.type = "checkbox";
                local.checked = settings.decider==="heuristic";
                local.onchange = ()=>{settings.decider=local.checked ? "heuristic" : settings.planner; render()};
                const wrap = el("label");
                wrap.append(local," "+t("heuristic"));
                area.append(wrap);
                if (!local.checked) area.append(modelPicker());
            } else if (role==="planner") area.append(modelPicker());
            else {
                const audioRole = role;
                const test = button("test",async ()=>{
                    test.disabled = true;
                    await call("test_audio",{role:audioRole,provider:settings[audioRole]},()=>report("passed"));
                    test.disabled = false;
                },can("test_audio"));
                area.append(field(role),field("tts_enabled"),el("p",t(audioRole==="stt"?"sttProbe":"ttsProbe")),test);
            }
            break;
        case "privacy": area.append(el("p",t("disclosure")),field("private_mode"),field("private_app"),field("image_policy",["auto","always","never"])); break;
        case "safety": area.append(el("p",t("tighten")),field("confirmations"),field("risk_threshold"),field("pointer_tolerance",["normal","assistive"]),localPath("policy"),policyEditor()); break;
        case "recipes": recipesView(); return;
        case "advanced": area.append(field("max_turns"),field("max_actions"),localPath("logs"),tokenEditor()); break;
    }
    area.append(save());
}
function recipesView() {
    if (!can("list_recipes")) { area.append(el("p",t("unavailable"))); return; }
    const current = generation;
    void call("list_recipes",{},(entries:{id:string,enabled:boolean}[])=>{
        if (generation !== current) return;
        if (!entries.length) area.append(el("p",t("noRecipes")));
        for (const {id,enabled} of entries) {
            const input = el("input");
            input.value = id;
            const update = (action:string)=>void call("update_recipe",{id,enabled,action,name:input.value.trim()},()=>{
                if (generation === current) { render(); report("saved"); }
            });
            const remove = button("deleteRecipe",()=>{
                controls.replaceChildren(el("span",t("confirmDelete")+" "+id+"?"),
                    button("deleteRecipe",()=>update("delete")),button("cancel",render));
            },can("update_recipe"));
            const controls = row(label("recipeName",input),
                button("rename",()=>update("rename"),can("update_recipe")),
                button(enabled?"disable":"enable",()=>update("toggle"),can("update_recipe")),remove);
            area.append(controls);
        }
    });
}
function setup() {
    const progress = el("progress");
    progress.max = 6;
    progress.value = step+1;
    area.append(progress,el("h1",t(["welcome","privacy","mic","models","trial","shortcuts"][step])));
    const next = button(step===5?"finish":"next",()=>{
        if (step===5) { step=0; go("panel"); }
        else { step++; render(); }
    },true,"primary");
    switch(step) {
        case 0: area.append(el("p",t("intro"))); break;
        case 1: {
            const check = el("input");
            check.type = "checkbox";
            check.checked = accepted;
            next.disabled = !accepted;
            check.onchange = ()=>{accepted=check.checked; next.disabled=!accepted};
            const wrap = el("label");
            wrap.append(check," "+t("accept"));
            area.append(el("p",t("disclosure")),wrap);
            break;
        }
        case 2: area.append(el("p",t("speak")),button("test",testMicrophone,can("test_microphone"))); break;
        case 3: role="planner"; area.append(modelPicker(),save()); break;
        case 4: area.append(el("p",t("trialText")),button("trial",()=>call("set_mode",{mode:"dry-run"},()=>{
            mode="dry-run"; task=t("trialText"); go("panel");
        }),can("set_mode") && can("submit_task"))); break;
        case 5: area.append(el("p",t("push_to_talk")+" · "+(settings.push_to_talk || "—")),el("p",t("escape"))); break;
    }
    area.append(row(button("back",()=>{step--;render()},step>0),next));
}
async function testMicrophone() {
    if (!host || !can("test_microphone")) return;
    const indicator = el("dialog",t("micActive"));
    indicator.oncancel = event=>event.preventDefault();
    document.body.append(indicator);
    indicator.showModal();
    try {
        const signal = await host.core.invoke("test_microphone");
        report(signal ? "micSignal" : "micQuiet");
    } catch {
        report("micError");
    } finally {
        indicator.close();
        indicator.remove();
    }
}
function historyView() {
    if (!can("list_history")) { area.append(el("p",t("unavailable"))); return; }
    const revision = generation;
    area.append(el("p",t("loading")));
    void call("list_history",{},runs=>{
        if (revision!==generation) return;
        area.replaceChildren(el("h1",t("history")));
        if (!runs.length) area.append(el("p",t("empty")));
        for (const run of runs) {
            const details = el("details","","card");
            details.append(el("summary",run.task),el("p",run.mode+" · "+run.provider.split("@")[0]));
            details.ontoggle = ()=>{
                if (!details.open) return;
                details.ontoggle = null;
                void call("get_run",{id:run.id},records=>{
                    for (const record of records) {
                        details.append(el("strong",t("turn")+" "+record.turn+"."+record.line+" · "+(record.outcome??"—")),el("p",record.action));
                        const table = el("table");
                        let previous:number|undefined;
                        for (const clock of ["observed_at","sent_at","first_token_at","parsed_at","dispatched_at","settled_at"]) {
                            const tr = el("tr");
                            const at = record[clock];
                            tr.append(el("td",t(clock)),el("td",at==null?"—":String(at)),el("td",at==null||previous==null?"—":(at-previous)+" ms"));
                            previous=at;
                            table.append(tr);
                        }
                        details.append(table);
                    }
                });
            };
            area.append(details);
        }
    });
}
function panel() {
    const input = el("textarea");
    input.placeholder = t("example");
    input.setAttribute("aria-label",t("prompt"));
    input.value = task;
    input.oninput = ()=>task=input.value;
    const modes = row(...["guide","dry-run","background","drive"].map(id=>{
        const pick = button(id,()=>{
            const apply = ()=>{mode=id;render()};
            if (host) void call("set_mode",{mode:id},apply);
            else apply();
        },!host || can("set_mode"));
        pick.setAttribute("aria-pressed",String(mode===id));
        return pick;
    }));
    modes.classList.add("modes");
    const list = el("div","","card");
    const sharing = el("div",host ? privacy || t("unknown") : t("local"),host ? "" : "offline");
    sharing.id = "privacy";
    list.id = "steps";
    list.setAttribute("aria-live","polite");
    if (!updates.length) list.append(el("span",t("idle")));
    else for (const line of updates) list.append(el("div",line));
    area.append(el("div","","orb"),el("h1",t("prompt"),"center"),input,modes,
        row(button("stop",()=>call("stop",{},()=>{}),can("stop")),
            button("send",()=>{
                if (!task.trim()) return input.focus();
                updates=[];
                void call("submit_task",{text:task},()=>{});
            },can("submit_task") && can("stop") && can("set_mode"),"primary")),list,sharing);
}
function go(target:string) { page=target; render(); }
function locale(value:unknown) {
    return value==="en" || (value==="auto" && navigator.language.startsWith("en")) ? "en" : "tr";
}
function render() {
    generation++;
    document.documentElement.lang = lang;
    headerBar.replaceChildren("Skynet",button("setup",()=>go("setup")),button(lang==="tr"?"EN":"TR",()=>{
        lang=lang==="tr"?"en":"tr";
        if ("language" in settings) settings.language=lang;
        render();
    }));
    nav.replaceChildren(...["panel","settings","history"].map(id=>{
        const b = button(id,()=>go(id));
        b.setAttribute("aria-pressed",String(page===id));
        return b;
    }));
    statusBar.textContent = host ? (page==="panel" ? t("escape") : privacy || t("unknown")) : t("offline");
    area.replaceChildren();
    area.scrollTop=0;
    ({settings:settingsView,history:historyView,setup,panel} as Record<string,()=>void>)[page]();
}
async function start() {
    if (!host) return render();
    try {
        const data = await host.core.invoke("get_settings");
        settings=data.settings;
        riskLimit=Number(settings.risk_threshold);
        catalog=data.vendors;
        lang=locale(settings.language);
        await host.event.listen("privacy_status",({payload})=>{
            privacy=String(payload);
            const sharing = area.querySelector("#privacy");
            if (sharing) sharing.textContent=privacy;
            else statusBar.textContent=privacy;
        });
        await host.event.listen("transcript",({payload})=>{
            task=String(payload);
            const input=area.querySelector("textarea");
            if (input) input.value=task;
        });
        await host.event.listen("task_update",({payload:p})=>{
            updates.push([p.line,p.verdict,p.ms==null?"":p.ms+" ms"].join(" · "));
            const list=area.querySelector("#steps");
            if (list) list.replaceChildren(...updates.map(line=>el("div",line)));
        });
        await host.event.listen("confirm_request",({payload:p})=>{
            const answer=(yes:boolean)=>{dialog.close();void call("confirm",{id:p.id,yes},()=>{})};
            dialog.replaceChildren(el("p",String(p.text)),row(button("no",()=>answer(false)),button("yes",()=>answer(true))));
            dialog.oncancel=()=>answer(false);
            dialog.showModal();
        });
        commands=data.commands;
        render();
    } catch { render(); report("failed"); }
}
void start();
