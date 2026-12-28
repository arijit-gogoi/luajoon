-- The LuaJoon of pages that runs in the browser, which src/browser.rs turns into JavaScript.
-- Each module adds its functions when it is loaded, and `script()` of `luajoon.datastar`
-- serves them with Datastar.

local browser = {}

---The functions by name, and what each signal starts as, both as JavaScript.
local functions, signals = {}, {}
local code, version

---@param more table<string, string>
---@param starts table<string, string>
function browser.add(more, starts)
  for name, js in pairs(more) do functions[name] = js end
  for name, js in pairs(starts) do signals[name] = js end
  code = nil
end

-- What functions call, where JavaScript differs from Lua. `ready` and `find` are for Datastar:
-- datastar_js.lua says where it calls them. JSON, which is what `data-show={open}` becomes when
-- the server knows it all, needs no function. These are its own names: `V` changes several signals
-- at once, `ue` is all of them, `Xt` its actions such as `post`, and `te` makes an error of them.
local HELPERS = [==[
const $lj={
starts:{%s},
functions:{%s},
entry(text){
let m=/^lj:(\w+)(?: (.*))?$/s.exec(text);if(!m)return null;
if(!Object.hasOwn($lj.functions,m[1]))throw new Error("The server has newer code than this page. Reload the page.");
return{names:$lj.functions[m[1]][0],run:$lj.functions[m[1]][1],given:m[2]?JSON.parse(m[2]):[]}},
ready(text){
let e=$lj.entry(text),names=e?e.names:[text,...[...text.matchAll(/\$(\w+)/g)].map(m=>m[1])],missing={};
for(let n of names)if(Object.hasOwn($lj.starts,n))missing[n]=$lj.starts[n];
if(Object.keys(missing).length)V(missing,{ifMissing:true})},
find(text,cleanups){
let e=$lj.entry(text);if(e)return(el,evt)=>e.run(ue,e.given,(name,address,options)=>{
let error=te.bind(0,{plugin:{type:"action",name},element:{id:el.id,tag:el.tagName}});
return Xt[name]({el,evt,error,cleanups},address,options)});
try{JSON.parse(text)}catch{return null}
return()=>JSON.parse(text)},
is:x=>x!==false&&x!=null,
not:x=>!$lj.is(x),
and:(a,b)=>$lj.is(a)?b():a,
or:(a,b)=>$lj.is(a)?a:b(),
compare(a,b){
let x=[...a],y=[...b];
for(let i=0;i<x.length&&i<y.length;i++)if(x[i]!==y[i])return x[i].codePointAt(0)-y[i].codePointAt(0);
return x.length-y.length},
less:(a,b)=>typeof a==="string"?$lj.compare(a,b)<0:a<b,
most:(a,b)=>typeof a==="string"?$lj.compare(a,b)<=0:a<=b,
mod:(a,b)=>a-Math.floor(a/b)*b,
size:s=>new TextEncoder().encode(s).length,
number(n){
if(n!==n)return"nan";
if(!Number.isFinite(n))return n>0?"inf":"-inf";
if(n===0)return Object.is(n,-0)?"-0":"0";
let sign=n<0?"-":"",[digits,power]=Math.abs(n).toExponential(13).split("e");
digits=digits.replace(".","").replace(/0+$/,"");power=+power;
if(power<-4||power>=14)return sign+digits[0]+(digits.length>1?"."+digits.slice(1):"")+"e"+(power<0?"-":"+")+String(Math.abs(power)).padStart(2,"0");
if(power<0)return sign+"0."+"0".repeat(-power-1)+digits;
digits=digits.padEnd(power+1,"0");
return sign+digits.slice(0,power+1)+(digits.length>power+1?"."+digits.slice(power+1):"")},
text:x=>typeof x==="number"?$lj.number(x):x,
show:x=>typeof x==="number"?Number.isSafeInteger(x)&&x!==0?String(x):$lj.number(x):$lj.is(x)?x:"",
part:x=>encodeURIComponent($lj.show(x)),
attribute:x=>typeof x==="number"?$lj.show(x):x??false,
};
]==]

local function sorted(all)
  local names = {}
  for name in pairs(all) do names[#names + 1] = name end
  table.sort(names)
  return names
end

local function join()
  if code then return end
  local starts, all = {}, {}
  for i, name in ipairs(sorted(signals)) do starts[i] = name .. ":" .. signals[name] end
  for i, name in ipairs(sorted(functions)) do all[i] = '"' .. name .. '":' .. functions[name] end
  local first, second = table.concat(starts, ","), table.concat(all, ",\n")
  code = HELPERS:gsub("%%s", function()
    local text = first
    first = second
    return text
  end)
  if #all == 0 and #starts == 0 then
    version = ""
    return
  end
  local sum = 0
  for i = 1, #code do sum = (sum * 31 + code:byte(i)) % 2 ^ 32 end
  version = ("-%x"):format(sum)
end

---@return string
function browser.code()
  join()
  return code
end

---Changes with the code. Empty without any.
---@return string
function browser.version()
  join()
  return version
end

---An attribute that names a function, with what the server gives it.
---@param attribute string
---@param name string
---@param count number how many values follow, since each can be nil
function browser.attribute(attribute, name, count, ...)
  local json = require("luajoon.json")
  local given = {}
  for i = 1, count do
    local value = (select(i, ...))
    if value == nil then
      given[i] = "null"
    elseif value == math.huge or value == -math.huge then
      -- JSON has no infinity, but this is what JavaScript reads as one.
      given[i] = value > 0 and "1e999" or "-1e999"
    else
      given[i] = json.encode(value)
    end
  end
  local text = "lj:" .. name .. (count > 0 and " [" .. table.concat(given, ",") .. "]" or "")
  return " " .. attribute .. '="' .. require("luajoon.html").text(text) .. '"'
end

return browser
