"use strict";

// Field definitions guide editing. The server resolves the actual launch policy.
const listOf = entry => ({list:entry});
const mapOf = entry => ({map:entry});
const fieldsOf = fields => ({fields});
const choiceOf = (...values) => ({choices:values});
const strings = listOf("text");
const ruleFields = {
  method:"text", path:"text", command:"text", query:mapOf("any"), params:mapOf("any"),
  operation_type:"text", operation_name:"text", fields:strings, tool:"any"
};
const endpointFields = {
  host:"text", port:"number", ports:listOf("number"), path:"text", protocol:"text", tls:"text",
  enforcement:"text", access:"text", rules:listOf(fieldsOf({allow:fieldsOf(ruleFields)})),
  deny_rules:listOf(fieldsOf(ruleFields)), allowed_ips:strings, allow_encoded_slash:"boolean",
  websocket_credential_rewrite:"boolean", request_body_credential_rewrite:"boolean",
  allow_uninspected_credentials:"boolean", persisted_queries:"text",
  graphql_persisted_queries:mapOf(fieldsOf({operation_type:"text",operation_name:"text",fields:strings})),
  graphql_max_body_bytes:"number",credential_signing:"text",signing_service:"text",signing_region:"text",
  credential_binding:fieldsOf({provider:"text"}),json_rpc:fieldsOf({max_body_bytes:"number"}),
  mcp:fieldsOf({versions:strings,max_body_bytes:"number",strict_tool_names:"boolean",allow_all_known_mcp_methods:"boolean"})
};
const sandboxPolicyFields = fieldsOf({
  version:"number",
  filesystem_policy:fieldsOf({include_workdir:"boolean",read_only:strings,read_write:strings}),
  landlock:fieldsOf({compatibility:choiceOf("best_effort","hard_requirement")}),
  process:fieldsOf({run_as_user:"text",run_as_group:"text"}),
  network_policies:mapOf(fieldsOf({name:"text",endpoints:listOf(fieldsOf(endpointFields)),binaries:listOf(fieldsOf({path:"text"}))})),
  network_middlewares:mapOf(fieldsOf({name:"text",middleware:"text",order:"number",on_error:"text",
    endpoints:fieldsOf({include:strings,exclude:strings}),config:mapOf("any")}))
});

function settingName(key) {
  const text=key.replaceAll("_"," ");
  return text.charAt(0).toUpperCase()+text.slice(1);
}

// Every control reads back its native JSON type. Empty lists, maps and omitted
// fields have different policy meanings and stay distinct through editing.
function configControl(parent, title, value, spec, locked=false) {
  if (spec==="any") return arbitrary();
  if (spec.list || spec.map || spec.fields) return collection();
  const control=spec.choices ? el("select") : input(title,spec==="boolean" ? "checkbox" : spec==="number" ? "number" : "text");
  if (spec.choices) {
    for (const option of new Set([...(value==null?[]:[value]),...spec.choices])) control.add(new Option(option,option));
  }
  if (spec==="boolean") control.checked=value===true;
  else if (value!=null) control.value=value;
  if (spec==="number") {control.step="any";control.required=true;}
  control.disabled=locked;
  field(parent,title,control);
  return ()=>spec==="boolean" ? control.checked : spec==="number" ? control.valueAsNumber : control.value;

  function arbitrary() {
    const wrapper=el("div",undefined,"config-any");
    parent.append(wrapper);
    const kind=el("select");
    const types={text:"Text",number:"Number",boolean:"Boolean",map:"Object",list:"List",null:"Null"};
    for (const [k,name] of Object.entries(types)) kind.add(new Option(name,k));
    kind.value=value==null?"null":Array.isArray(value)?"list":typeof value==="object"?"map":typeof value==="string"?"text":typeof value;
    kind.disabled=locked;
    field(wrapper,title+" type",kind);
    const body=el("div");wrapper.append(body);
    let read;
    function render(v) {
      body.replaceChildren();
      const type=kind.value;
      read=type==="null" ? ()=>null : configControl(body,title,v,type==="list"?listOf("any"):type==="map"?mapOf("any"):type,locked);
    }
    render(value);kind.onchange=()=>render(undefined);
    return ()=>read();
  }

  function collection() {
    const group=el("details",undefined,"config-group");
    const summary=el("summary");
    const rows=el("div",undefined,"config-rows");
    group.append(summary,rows);parent.append(group);
    const entries=[];
    const isList=Boolean(spec.list);
    const nextField=spec.fields ? el("select") : null;
    const keyInput=spec.map ? input(title+" key") : null;
    const add=button(isList?"Add item":"Add setting",()=>appendNew());
    function update() {
      summary.textContent=title+" · "+entries.length;
      if (nextField) {
        nextField.replaceChildren();
        for(const key of Object.keys(spec.fields).filter(k=>!entries.some(e=>e.key===k)))
          nextField.add(new Option(settingName(key),key));
        add.disabled=!nextField.length;
      }
    }
    function row(key,initial) {
      const item=el("div",undefined,"config-row");
      const slot=el("div");
      item.append(slot);rows.append(item);
      const entrySpec=isList?spec.list:spec.map||Object.getOwnPropertyDescriptor(spec.fields,key)?.value||"any";
      const caption=isList?"Item":spec.fields?settingName(key):key;
      const read=configControl(slot,caption,initial,entrySpec,locked);
      const entry={key,read};entries.push(entry);
      if(!locked) {
        const remove=button("Remove",()=>{entries.splice(entries.indexOf(entry),1);item.remove();update();});
        remove.setAttribute("aria-label","Remove "+caption);item.append(remove);
      }
      return slot;
    }
    function appendNew() {
      const key=isList?null:nextField?nextField.value:keyInput.value.trim();
      if (!isList && (!key || entries.some(e=>e.key===key))) {
        if (keyInput) {keyInput.setCustomValidity("Enter a unique name.");keyInput.reportValidity();}
        return;
      }
      const slot=row(key,undefined);
      if (keyInput) keyInput.value="";
      update();
      const details=slot.querySelector("details");if(details)details.open=true;
      slot.querySelector("input,select,summary")?.focus();
    }
    for (const [key,v] of Object.entries(value||{})) row(key,v);
    if (!locked) {
      const bar=el("div",undefined,"config-add");
      if (nextField) {nextField.setAttribute("aria-label",title+" setting");bar.append(nextField);}
      if (keyInput) {keyInput.placeholder="Name";keyInput.setAttribute("aria-label",title+" name");keyInput.oninput=()=>keyInput.setCustomValidity("");bar.append(keyInput);}
      bar.append(add);group.append(bar);
    }
    update();
    return ()=>isList?entries.map(e=>e.read()):Object.fromEntries(entries.map(e=>[e.key,e.read()]));
  }
}
