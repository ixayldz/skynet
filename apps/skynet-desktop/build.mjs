// Offline preview, Node 24+. The desktop host provides the actual parsed vendor catalog.
import { readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
const messages = { tr: JSON.parse(read("tr.json")), en: JSON.parse(read("en.json")) };
if (Object.keys(messages.tr).sort().join() !== Object.keys(messages.en).sort().join())
    throw Error("Mismatched translations");

const vendors = read("../../crates/skynet-models/vendors.toml").split("[[vendor]]").slice(1).map(block => {
    const field = key => block.match(new RegExp('^' + key + ' = "([^"]*)"', 'm'))[1];
    const regions = [...block.match(/^regions = (.*)$/m)[1].matchAll(/([\w-]+) = "/g)].map(m => m[1]);
    const models = [...block.matchAll(/{ id = "([^"]+)", label = "([^"]+)"(.*)}/g)]
        .map(([,id,label,rest]) => ({id,label,recommended:rest.includes("recommended = true")}));
    if (!regions.includes(field("default_region"))) throw Error(field("id"));
    return {id:field("id"),name:field("name"),list_models:/^list_models = true/m.test(block),needs_key:!!field("key_env"),default_region:field("default_region"),regions,models};
});
const data = JSON.stringify({messages,vendors}).replaceAll("<","\\u003c");
const script = stripTypeScriptTypes(read("main.ts"));
new Function(script); // Syntax check before writing the preview
mkdirSync(new URL("dist/", import.meta.url), {recursive:true});
writeFileSync(new URL("dist/index.html", import.meta.url), `<!doctype html>
<html lang="tr"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Skynet</title><style>${read("style.css")}</style>
<body><main><header></header><nav></nav><section></section><footer role="status"></footer></main>
<dialog></dialog><script id="data" type="application/json">${data}</script><script>${script}</script></body></html>`);
