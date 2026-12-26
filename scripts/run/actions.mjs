// Real JDT LS -> plugin backend -> Java/JUnit. Host services are scripted;
// semantic targets, classpaths and runner arguments come from upstream JDT.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {existsSync,mkdirSync,mkdtempSync,readFileSync,readdirSync,rmSync,statSync,writeFileSync} from 'node:fs';
import {dirname,join,resolve} from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {performance} from 'node:perf_hooks';
import {Client} from '../package/lsp-client.mjs';
import {prepareRunPackage} from './prepare.mjs';
import {preparedRuntimes} from '../package/jdtls-test-inputs.mjs';

const repository=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
const backendPath=resolve(process.argv[2]??join(repository,'target/debug',process.platform==='win32'?'lithe-java-backend.exe':'lithe-java-backend'));
const prepared=process.env.LITHE_RUN_INPUTS?JSON.parse(readFileSync(process.env.LITHE_RUN_INPUTS)):prepareRunPackage(backendPath);
const {pkg,home,java,jdk}=prepared;
const stage=join(repository,'.artifacts/run');
const root=mkdtempSync(join(stage,'project with spaces 中文 '));
// Eclipse refuses a project that contains its own language-server workspace.
const runtime=mkdtempSync(join(stage,'runtime-'));
const manifest=JSON.parse(readFileSync(join(pkg,'plugin.json')));
const reference={contextID:'run-test',generation:1};
const folders=[{rootID:'root',name:'Run actions',path:root,uri:pathToFileURL(root).href}];
const workspace={...reference,context:reference,authority:{kind:'local'},folders};
const relative='src/demo/RunSpec.java';
const mainPath='src/demo/App.java';
const mainSource='package demo;\npublic class App {\n    public static void main(String[] args) { System.out.println("MAIN_OK"); }\n}\n';
const source='package demo;\nimport org.junit.Test;\nimport static org.junit.Assert.*;\npublic class RunSpec {\n    @Test public void selected() { System.out.println("SELECTED_OK"); assertEquals(4, 2 + 2); }\n\n    @Test public void sibling() { fail("SIBLING_MUST_NOT_RUN"); }\n}\n';
mkdirSync(join(root,'src/demo'),{recursive:true});writeFileSync(join(root,relative),source);
writeFileSync(join(root,mainPath),mainSource);
// JUnit is a dependency of the Eclipse project, outside the plugin package.
writeFileSync(join(root,'.project'),'<projectDescription><name>RunActions</name><buildSpec><buildCommand><name>org.eclipse.jdt.core.javabuilder</name></buildCommand></buildSpec><natures><nature>org.eclipse.jdt.core.javanature</nature></natures></projectDescription>');
writeFileSync(join(root,'.classpath'),'<classpath><classpathentry kind="src" path="src"/><classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER"/><classpathentry kind="con" path="org.eclipse.jdt.junit.JUNIT_CONTAINER/4"/><classpathentry kind="output" path="bin"/></classpath>');
let backend,server,configuration={},operation=0,saveFailure=false;
let snapshot;
const launches=[],events=[],results=[],summaries=[];
const inventory=directory=>{const items=[];function visit(path,label){if(statSync(path).isDirectory())for(const name of readdirSync(path).sort())visit(join(path,name),`${label}/${name}`);else items.push([label,createHash('sha256').update(readFileSync(path)).digest('hex')]);}visit(directory,'');return items;};
const baseline=inventory(pkg),jdtBaseline=inventory(home);
const platform={os:{win32:'windows',darwin:'macos'}[process.platform]??process.platform,arch:process.arch==='arm64'?'arm64':'x86_64'};
function invoke(functionID,params){return backend.request('lithe/function/invoke',{functionID,context:reference,operationID:`run-${++operation}`,params},150000);}
function click(action,version=snapshot.document.version){return invoke('java.runAction',{documentID:snapshot.document.documentID,expectedVersion:version,actionID:action.id,data:action.invoke.params});}
async function check(name,body){const start=performance.now();await body();results.push({name,milliseconds:Math.round(performance.now()-start)});console.log(`PASS ${name}`);}
function execute(plan) {
  assert.deepEqual(plan.process.executable, {kind: 'tool', tool: 'java'});
  const args = [...plan.process.arguments];
  const files = plan.temporaryFiles ?? [];
  // This fixture intentionally uses a Unicode project path. Model the host's
  // run/start file lifecycle, keeping the scratch JAR outside the project.
  const scratch = mkdtempSync(join(stage, 'launch-'));
  try {
    if (process.platform === 'win32') {
      assert.deepEqual(files.map(file => file.name), ['classpath.jar']);
      const jar = join(scratch, 'classpath.jar');
      const index = args.indexOf('${temporaryFile:classpath.jar}');
      assert.ok(index > 0, 'host-owned class path argument');
      assert.ok(['-cp', '-classpath', '--class-path'].includes(args[index - 1]));
      writeFileSync(jar, Buffer.from(files[0].base64, 'base64'), {flag: 'wx'});
      args[index] = jar;
    } else {
      assert.deepEqual(files, []);
    }
    const run = spawnSync(java, args, {
      cwd: join(root, plan.process.workingDirectory), encoding: 'utf8',
      timeout: 60000, maxBuffer: 4 * 1024 * 1024, windowsHide: true,
    });
    backend.notify('lithe/host/run/didExit', {runID: `run-${launches.length}`, exitCode: run.status});
    assert.ifError(run.error);
    assert.equal(run.status, 0, run.stdout + run.stderr);
    return run.stdout + run.stderr;
  } finally {
    rmSync(scratch, {recursive: true, force: true});
  }
}
try{
 backend=new Client(join(pkg,manifest.backend.launch.path),[],{windowsHide:true,hostRequests:{
  'lithe/host/getCapabilities':()=>({services:{editor:{methods:['lithe/host/editor/registerActions']},run:{methods:['lithe/host/run/start']}}}),
  'lithe/host/workspace/listContexts':()=>({contexts:[workspace]}),
  'lithe/host/workspace/getContext':()=>workspace,
  'lithe/host/workspace/getFolders':()=>({folders}),
  'lithe/host/functions/providers':()=>({providers:[]}),
  'lithe/host/editor/registerActions':()=>({subscriptionID:`actions-${++operation}`}),
  'lithe/host/subscriptions/dispose':()=>({}),
  'lithe/host/languageServer/request':async p=>({value:await server.request(p.method,p.params,p.timeoutMilliseconds??60000)}),
  'lithe/host/languageServer/notify':p=>{if(p.method==='workspace/didChangeConfiguration')configuration=p.params.settings;server?.notify(p.method,p.params);return {};},
  'lithe/host/documents/getSnapshot':()=>snapshot,
  'lithe/host/documents/list':()=>({documents:[snapshot.document]}),
  'lithe/host/documents/save':()=>{events.push('save');if(saveFailure)throw Error('Test save refused');writeFileSync(join(root,snapshot.document.path),snapshot.text);return {document:snapshot.document};},
  'lithe/host/run/start':p=>{events.push('start');launches.push(p);return {runID:`run-${launches.length}`};},
  'lithe/host/window/showInformation':p=>{summaries.push(p);return {};},
  'lithe/host/window/showWarning':p=>{summaries.push(p);return {};},
 }});
 await backend.request('initialize',{capabilities:{experimental:{litheFunctions:{versions:[0]},litheLogging:{versions:[0]}}}});backend.notify('initialized',{});
 const inputs={home,java,jdkHome:jdk,tools:{'jdtls-runtime':{executable:java,home:jdk,version:'25.0.5'},java:{executable:java,home:jdk,version:'25.0.5'}}};
 const params={serverID:'java',platform,settings:{logLevel:'WARNING'},tools:inputs.tools};
 params.runtimes=await preparedRuntimes(backend,manifest,platform,inputs,`runtime-${++operation}`);
 for(const [key,name] of Object.entries({stateDirectory:'state',workspaceStateDirectory:'workspace-state',logDirectory:'logs',temporaryDirectory:'tmp'})){params[key]=join(runtime,name);mkdirSync(params[key],{recursive:true});}
 const launch=await invoke('java.resolveLaunch',params);configuration=launch.workspaceConfiguration;
 server=new Client(java,launch.arguments,{windowsHide:true,env:{...process.env,...launch.environment},hostRequests:{'workspace/configuration':p=>p.items.map(item=>item.section?item.section.split('.').reduce((value,key)=>value?.[key],configuration)??null:configuration)}});
 await server.request('initialize',{processId:null,rootUri:pathToFileURL(root).href,workspaceFolders:[{uri:pathToFileURL(root).href,name:'Run actions'}],capabilities:{workspace:{configuration:true,workspaceFolders:true},textDocument:{publishDiagnostics:{}}},initializationOptions:launch.initializationOptions},120000);server.notify('initialized',{});
 backend.notify('lithe/host/languageServer/didChangeState',{context:reference,serverID:'java',generation:1,state:'running'});
 async function openAndCollect(path,text,match){
  snapshot={document:{documentID:path,version:1,path},text};
  const uri=pathToFileURL(join(root,path)).href;
  server.notify('textDocument/didOpen',{textDocument:{uri,languageId:'java',version:1,text}});
  const deadline=performance.now()+90000;let actions=[];
  while(performance.now()<deadline){
   actions=(await invoke('java.collectActions',snapshot)).actions;
   if(actions.some(match))break;
   await new Promise(resolve=>setTimeout(resolve,200));
  }
  return {uri,actions,action:actions.find(match)};
 }
 const {uri:mainUri,actions:mainActions,action:main}=await openAndCollect(mainPath,mainSource,a=>a.icon==='run');
 assert.ok(main,JSON.stringify(mainActions));
 await check('current file runs the main class found by JDT',async()=>{events.length=0;await click(main);assert.deepEqual(events,['save','start']);assert.match(execute(launches.at(-1)),/MAIN_OK/);});
 server.notify('textDocument/didClose',{textDocument:{uri:mainUri}});
 const {uri,actions,action:selected}=await openAndCollect(relative,source,a=>a.title.includes('selected'));
 assert.ok(selected,JSON.stringify(actions));
 await check('single JUnit method excludes a failing sibling',async()=>{await click(selected);const output=execute(launches.at(-1));assert.match(output,/SELECTED_OK/);assert.doesNotMatch(output,/SIBLING_MUST_NOT_RUN/);});
 await check('stale version never saves or starts',async()=>{events.length=0;await assert.rejects(click(selected,0));assert.deepEqual(events,[]);});
 await check('save failure blocks execution',async()=>{events.length=0;saveFailure=true;try{await assert.rejects(click(selected));assert.deepEqual(events,['save']);}finally{saveFailure=false;}});
 await check('rerun revalidates the open document',async()=>{events.length=0;await invoke('java.rerun',selected.invoke.params);assert.deepEqual(events,['save','start']);execute(launches.at(-1));});
 await check('removed declaration never launches',async()=>{snapshot={...snapshot,document:{...snapshot.document,version:2},text:source.replace('selected()', 'renamed()')};server.notify('textDocument/didChange',{textDocument:{uri,version:2},contentChanges:[{text:snapshot.text}]});events.length=0;await assert.rejects(click(selected));assert.deepEqual(events,[]);});
 await check('unsafe paths are rejected',async()=>{for(const path of ['../RunSpec.java','C:/RunSpec.java','a\\RunSpec.java','/RunSpec.java'])await assert.rejects(invoke('java.collectActions',{document:{path},text:source}));});
 assert.deepEqual(inventory(pkg),baseline,'Installed package changed');assert.deepEqual(inventory(home),jdtBaseline,'JDT LS files changed');
 writeFileSync(join(stage,'evidence.json'),JSON.stringify({platform:process.platform,architecture:process.arch,results,fixtures:[{path:mainPath,text:mainSource,actions:mainActions},{path:relative,text:source,actions}],commands:launches.map(p=>p.process)},null,2));
}catch(error){
 const log=join(runtime,'workspace-state/data/.metadata/.log');
 if(existsSync(log))writeFileSync(join(stage,'last-failure.log'),readFileSync(log));
 throw error;
}finally{
 try{
  for(const client of [server,backend]){if(!client)continue;try{await client.request('shutdown',null,5000);client.notify('exit',null);}catch{}try{await client.close();}catch(error){console.error('Client cleanup failed:',error.message);process.exitCode=1;}}
 }finally{rmSync(root,{recursive:true,force:true});rmSync(runtime,{recursive:true,force:true});rmSync(pkg,{recursive:true,force:true});}
}
