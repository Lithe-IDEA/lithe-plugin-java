// Real JDT LS -> plugin backend -> Java/JUnit. Host services are scripted;
// semantic targets, classpaths and runner arguments come from upstream JDT.
import assert from 'node:assert/strict';
import {execFile,spawnSync} from 'node:child_process';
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
const modular=process.argv.includes('--modular');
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
mkdirSync(join(root,'src/demo'),{recursive:true});
writeFileSync(join(root,mainPath),mainSource);
// JUnit is a dependency of the Eclipse project, outside the plugin package.
writeFileSync(join(root,'.project'),'<projectDescription><name>RunActions</name><buildSpec><buildCommand><name>org.eclipse.jdt.core.javabuilder</name></buildCommand></buildSpec><natures><nature>org.eclipse.jdt.core.javanature</nature></natures></projectDescription>');
if(modular){
 writeFileSync(join(root,'src/module-info.java'),'module demo.module { exports demo; }\n');
 mkdirSync(join(root,'.settings'));
 writeFileSync(join(root,'.settings/org.eclipse.jdt.core.prefs'),'eclipse.preferences.version=1\norg.eclipse.jdt.core.compiler.codegen.targetPlatform=17\norg.eclipse.jdt.core.compiler.compliance=17\norg.eclipse.jdt.core.compiler.source=17\n');
 writeFileSync(join(root,'.classpath'),'<classpath><classpathentry kind="src" path="src"/><classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER"><attributes><attribute name="module" value="true"/></attributes></classpathentry><classpathentry kind="output" path="bin"/></classpath>');
}else{
 writeFileSync(join(root,relative),source);
 writeFileSync(join(root,'.classpath'),'<classpath><classpathentry kind="src" path="src"/><classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER"/><classpathentry kind="con" path="org.eclipse.jdt.junit.JUNIT_CONTAINER/4"/><classpathentry kind="output" path="bin"/></classpath>');
}
let backend,server,configuration={},operation=0,saveFailure=false;
let snapshot;
const launches=[],events=[],results=[],testSessions=[];
let testExecution,completed;
async function runTest(start,filter={},expected='selected') {
 const before=testSessions.length;
 events.length=0;
 await start();
 assert.equal(testSessions.length,before+1);
 assert.deepEqual(events,['save','start']);
 const session=testSessions.at(-1);
 assert.deepEqual(session.filters,['suite','case']);
 const {exitCode,testResults}=await invoke(session.runner,{runID:session.runID,data:session.data,...filter});
 const {output,error}=await testExecution;
 assert.ifError(error);
 assert.equal(exitCode,0);
 assert.equal(testResults.format,'litheTestResults');
 assert.equal(testResults.tests.length,1);
 const row=testResults.tests[0];
 assert.equal(row.case,expected);
 assert.equal(row.path,relative);
 assert.equal(row.status,expected==='selected'?'passed':'failed');
 completed={runID:session.runID,tests:testResults.tests};
 const feedback=await invoke(session.onFinish,{runID:session.runID,outcome:row.status,total:1});
 assert.deepEqual(feedback.documents,[snapshot.document.documentID]);
 const visible=(await invoke('java.collectActions',snapshot)).actions;
 assert.equal(visible.find(a=>a.title.includes(expected))?.icon,'test-'+row.status);
 return output;
}
const inventory=directory=>{const items=[];function visit(path,label){if(statSync(path).isDirectory())for(const name of readdirSync(path).sort())visit(join(path,name),`${label}/${name}`);else items.push([label,createHash('sha256').update(readFileSync(path)).digest('hex')]);}visit(directory,'');return items;};
const baseline=inventory(pkg),jdtBaseline=inventory(home);
const platform={os:{win32:'windows',darwin:'macos'}[process.platform]??process.platform,arch:process.arch==='arm64'?'arm64':'x86_64'};
function invoke(functionID,params){return backend.request('lithe/function/invoke',{functionID,context:reference,operationID:`run-${++operation}`,params},150000);}
function click(action,version=snapshot.document.version){return invoke('java.runAction',{documentID:snapshot.document.documentID,expectedVersion:version,actionID:action.id,data:action.invoke.params});}
async function check(name,body){const start=performance.now();await body();results.push({name,milliseconds:Math.round(performance.now()-start)});console.log(`PASS ${name}`);}
function executeApplication(plan) {
  // A saved launch uses the same host-owned classpath JAR as a gutter launch.
  const keys = process.platform === 'win32' && plan.arguments.includes('${temporaryFile:classpath.jar}')
    ? ['arguments', 'temporaryFiles'] : ['arguments'];
  assert.deepEqual(Object.keys(plan).sort(), keys);
  return execute({
    process: {executable: {kind: 'tool', tool: 'java'}, arguments: plan.arguments, workingDirectory: '.'},
    temporaryFiles: plan.temporaryFiles,
  });
}
function launchArguments(plan, scratch) {
  const args = [...plan.process.arguments];
  const files = plan.temporaryFiles ?? [];
  if (process.platform === 'win32' && (!modular || args.includes('${temporaryFile:classpath.jar}'))) {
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
  return args;
}
function execute(plan) {
  assert.deepEqual(plan.process.executable, {kind: 'tool', tool: 'java'});
  // This fixture intentionally uses a Unicode project path. Model the host's
  // run/start file lifecycle, keeping the scratch JAR outside the project.
  const scratch = mkdtempSync(join(stage, 'launch-'));
  try {
    const args = launchArguments(plan, scratch);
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
  'lithe/host/languageServer/request':async p=>{
   if(p.method==='workspace/executeCommand'){
    const javaServer=manifest.languageServers.find(server=>server.languageID==='java');
    assert.ok(javaServer.commands.includes(p.params.command),'Undeclared command '+p.params.command);
   }
   return {value:await server.request(p.method,p.params,p.timeoutMilliseconds??60000)};
  },
  'lithe/host/languageServer/notify':p=>{if(p.method==='workspace/didChangeConfiguration')configuration=p.params.settings;server?.notify(p.method,p.params);return {};},
  'lithe/host/documents/getSnapshot':()=>snapshot,
  'lithe/host/documents/list':()=>({documents:[snapshot.document]}),
  'lithe/host/documents/save':()=>{events.push('save');if(saveFailure)throw Error('Test save refused');writeFileSync(join(root,snapshot.document.path),snapshot.text);return {document:snapshot.document};},
  'lithe/host/tests/start':p=>{
   events.push('start');
   const runID='test-'+(testSessions.length+1);
   testSessions.push({...p,runID});
   return {runID};
  },
  'lithe/host/tests/results':p=>{
   assert.equal(p.runID,completed.runID);
   assert.equal(p.offset,0);
   return {tests:completed.tests};
  },
  'lithe/host/run/start':p=>{
   launches.push(p);
   const runID='run-'+launches.length;
   if(!p.testRunID) events.push('start');
   else {
    assert.equal(p.testRunID,testSessions.at(-1).runID);
    assert.deepEqual(p.process.executable,{kind:'tool',tool:'java'});
    const scratch=mkdtempSync(join(stage,'test-launch-'));
    testExecution=new Promise(done=>{
     execFile(java,launchArguments(p,scratch),{cwd:join(root,p.process.workingDirectory),timeout:60000,maxBuffer:4*1024*1024,windowsHide:true},
      (error,stdout,stderr)=>{
       backend.notify('lithe/host/run/didExit',{runID,exitCode:error?.code??0});
       done({error,output:stdout+stderr});
      });
    }).finally(()=>rmSync(scratch,{recursive:true,force:true}));
   }
   return {runID};
  },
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
 await check('External Libraries opens the configured JDK and attached dependencies in a read-only editor',async()=>{
  const window=manifest.ui.toolWindows.find(entry=>entry.placement==='project'&&entry.languageID==='java');
  assert.ok(window&&manifest.activationEvents.includes('onView:'+window.id));
  const event=(event,data={})=>invoke(window.view.function,{surface:{toolWindowID:window.id},instance:'view-test',event,language:'en',...data});
  const entries=async (trigger,data)=>(await event(trigger,data)).view[0].items;
  const expand=item=>entries('expand',{node:'libraries',item:item.id,value:true});
  const child=(listing,parent)=>listing.find(row=>row.id===parent.id)?.children;
  const source=async(row,className)=>{
   assert.ok(row?.contentURI?.startsWith('jdt://contents/'),className+' must keep its JDT URI');
   const content=await invoke('java.classFileContents',{uri:row.contentURI});
   assert.ok(content.includes('class '+className),'Missing '+className);
  };
  const roots=await entries('open');
  try{
   const sdk=roots.find(entry=>entry.label.startsWith('JDK'));
   assert.ok(sdk,JSON.stringify(roots.map(r=>r.label)));
   const module=child(await expand(sdk),sdk).find(item=>item.label==='java.base');
   assert.ok(module,'No java.base in workspace JDK');
   const packages=listing=>child(child(listing,sdk),module);
   const pkg=packages(await expand(module)).find(item=>item.label==='java.util');
   assert.ok(pkg,'No java.util in java.base');
   const classes=child(packages(await expand(pkg)),pkg);
   await source(classes.find(item=>item.label==='ArrayList'),'ArrayList');
   if(!modular){
    const jar=roots.find(item=>/junit.*\.jar$/i.test(item.label));
    assert.ok(jar,JSON.stringify(roots.map(r=>r.label)));
    const junit=child(await expand(jar),jar).find(item=>item.label==='org.junit');
    assert.ok(junit,jar.label);
    await source(child(child(await expand(junit),jar),junit).find(item=>item.label==='Assert'),'Assert');
   }
   const collapsed=await entries('expand',{node:'libraries',item:sdk.id,value:false});
   assert.equal(child(collapsed,sdk),undefined);
   assert.equal(child(await entries('refresh'),sdk),undefined);
  }finally{await event('close');}
 });
 await check('current file runs the main class found by JDT',async()=>{events.length=0;await click(main);assert.deepEqual(events,['save','start']);assert.match(execute(launches.at(-1)),/MAIN_OK/);});
 server.notify('textDocument/didClose',{textDocument:{uri:mainUri}});
 if(modular){
  await check('named modules run from the gutter and from a saved application',async()=>{
   const {targets}=await invoke('java.mainClasses',{});
   const mainClass='demo.module/demo.App';
   assert.deepEqual(targets.map(item=>item.values.mainClass),[mainClass]);
   const {values}=targets[0];
   const plan=await invoke('java.planApplication',{values});
   const debug=await invoke('java.planApplication',{values,debugPort:5005});
   for(const args of [launches.at(-1).process.arguments,plan.arguments,debug.arguments]){
    assert.deepEqual(args.slice(-2),['--module',mainClass]);
   }
   assert.match(executeApplication(plan),/MAIN_OK/);
  });
 }else{
  const {uri,actions,action:selected}=await openAndCollect(relative,source,a=>a.title.includes('selected'));
  assert.ok(selected,JSON.stringify(actions));
  await check('saved Application chooses a main class, preserves VM arguments and only plans a launch',async()=>{
   events.length=0;
   const {targets}=await invoke('java.mainClasses',{});
   const target=targets.find(item=>item.values.mainClass==='demo.App');
   assert.ok(target,JSON.stringify(targets));
   const values={...target.values,vmOptions:['-Dmode=two words','-Dfile.encoding=UTF-8']};
   const plan=await invoke('java.planApplication',{values});
   assert.equal(plan.arguments.at(-1),'demo.App');
   assert.ok(plan.arguments.includes('-Dmode=two words'));
   assert.equal(plan.arguments.filter(arg=>arg.startsWith('-Dfile.encoding=')).length,1);
   assert.match(executeApplication(plan),/MAIN_OK/);
   const debug=await invoke('java.planApplication',{values,debugPort:5005});
   assert.ok(debug.arguments[0].endsWith('address=localhost:5005'));
   for(const invalid of [{values:{mainClass:'demo.Missing'}},{values:{...values,module:'other'}},{values,debugPort:0}]){
    await assert.rejects(invoke('java.planApplication',invalid));
   }
   assert.deepEqual(events,[]);
  });
  await check('closed main editor can launch again without saving the selected test file',async()=>{
   events.length=0;
   await invoke('java.rerun',main.invoke.params);
   assert.deepEqual(events,['start']);
   const plan=launches.at(-1);
   assert.deepEqual(plan.rerun.data,main.invoke.params);
   assert.deepEqual(plan.rerun.alternateData,main.alternatives[0].invoke.params);
   assert.match(execute(plan),/MAIN_OK/);
  });
  await check('a stale closed-file launch never runs a different main class',async()=>{
   events.length=0;
   await assert.rejects(invoke('java.rerun',{...main.invoke.params,mainClass:'demo.Missing'}));
   await assert.rejects(invoke('java.rerun',{...main.invoke.params,path:'../App.java'}));
   assert.deepEqual(events,[]);
  });
  await check('single JUnit method excludes a failing sibling',async()=>{const output=await runTest(()=>click(selected));assert.match(output,/SELECTED_OK/);assert.doesNotMatch(output,/SIBLING_MUST_NOT_RUN/);});
  await check('stale version never saves or starts',async()=>{events.length=0;await assert.rejects(click(selected,0));assert.deepEqual(events,[]);});
  await check('save failure blocks execution',async()=>{events.length=0;saveFailure=true;try{await assert.rejects(click(selected));assert.deepEqual(events,['save']);}finally{saveFailure=false;}});
  await check('rerun revalidates the open document',async()=>{await runTest(()=>invoke('java.rerun',selected.invoke.params));});
  await check('a failed row reruns only its current JDT method',async()=>{
   const suite=actions.find(action=>action.icon==='run-all');
   assert.ok(suite);
   const output=await runTest(()=>click(suite),{suite:'demo.RunSpec',case:'sibling'},'sibling');
   assert.doesNotMatch(output,/SELECTED_OK/);
   const row=completed.tests[0];
   assert.match(row.message,/SIBLING_MUST_NOT_RUN/);
   assert.equal(row.line,source.split('\n').findIndex(line=>line.includes('fail("SIBLING'))+1);
  });
  await check('removed declaration never launches',async()=>{snapshot={...snapshot,document:{...snapshot.document,version:2},text:source.replace('selected()', 'renamed()')};server.notify('textDocument/didChange',{textDocument:{uri,version:2},contentChanges:[{text:snapshot.text}]});events.length=0;await assert.rejects(click(selected));assert.deepEqual(events,[]);});
  await check('unsafe paths are rejected',async()=>{for(const path of ['../RunSpec.java','C:/RunSpec.java','a\\RunSpec.java','/RunSpec.java'])await assert.rejects(invoke('java.collectActions',{document:{path},text:source}));});
  writeFileSync(join(stage,'evidence.json'),JSON.stringify({platform:process.platform,architecture:process.arch,results,fixtures:[{path:mainPath,text:mainSource,actions:mainActions},{path:relative,text:source,actions}],commands:launches.map(p=>p.process)},null,2));
 }
 assert.deepEqual(inventory(pkg),baseline,'Installed package changed');assert.deepEqual(inventory(home),jdtBaseline,'JDT LS files changed');
}catch(error){
 const log=join(runtime,'workspace-state/data/.metadata/.log');
 if(existsSync(log))writeFileSync(join(stage,'last-failure.log'),readFileSync(log));
 throw error;
}finally{
 try{
  for(const client of [server,backend]){if(!client)continue;try{await client.request('shutdown',null,5000);client.notify('exit',null);}catch{}try{await client.close();}catch(error){console.error('Client cleanup failed:',error.message);process.exitCode=1;}}
 }finally{rmSync(root,{recursive:true,force:true});rmSync(runtime,{recursive:true,force:true});rmSync(pkg,{recursive:true,force:true});}
}
