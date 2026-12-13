// Run against the assembled package, including the endpoint from plugin.json.
// Usage: node scripts/run/test-set-value.mjs <package>
import assert from 'node:assert/strict';
import {once} from 'node:events';
import {mkdirSync,mkdtempSync,readFileSync,realpathSync,rmSync,writeFileSync} from 'node:fs';
import {connect} from 'node:net';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {Client} from '../package/lsp-client.mjs';
import {answeredExecutable,serverInputs} from '../package/jdtls-test-inputs.mjs';
import {runTool} from './process.mjs';

// DAP events (notably stopped) can arrive before the corresponding response.
class DebugClient {
  constructor(port) {
    this.socket=connect({host:'127.0.0.1',port});
    this.socket.on('error',error=>this.socket.destroy(error));
    this.messages=this.read();
    this.events=[];
    this.seq=0;
  }
  async *read() {
    let buffer=Buffer.alloc(0);
    for await(const bytes of this.socket) {
      buffer=Buffer.concat([buffer,bytes]);
      assert.ok(buffer.length<1024*1024,'Unexpected DAP response size');
      while(true) {
        const end=buffer.indexOf('\r\n\r\n');
        if(end<0)break;
        const length=Number(/Content-Length: (\d+)/i.exec(buffer.subarray(0,end).toString())?.[1]);
        assert.ok(Number.isSafeInteger(length));
        if(buffer.length<end+4+length)break;
        const message=JSON.parse(buffer.subarray(end+4,end+4+length));
        buffer=buffer.subarray(end+4+length);
        yield message;
      }
    }
  }
  async wait(label,accept) {
    const timer=setTimeout(()=>this.socket.destroy(Error(`Timeout waiting for ${label}`)),30000);
    try {
      for(;;) {
        const {done,value}=await this.messages.next();
        assert.ok(!done,`Disconnected while waiting for ${label}`);
        if(accept(value))return value;
        if(value.type==='event')this.events.push(value);
        else assert.fail(JSON.stringify(value));
      }
    }finally{clearTimeout(timer);}
  }
  async request(command,args={}) {
    const seq=++this.seq;
    const body=JSON.stringify({type:'request',seq,command,arguments:args});
    this.socket.write(`Content-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`);
    const response=await this.wait(command,m=>m.type==='response'&&m.request_seq===seq);
    if(!response.success)throw Error(`${command}: ${response.message}`);
    return response.body;
  }
  async event(name) {
    const match=m=>m.event===name;
    return (this.events.find(match)??await this.wait(name,match)).body;
  }
}

const source=`import java.util.*;
public class Sample {
  static int calls;
  static int writes;
  static class ThrowingList extends ArrayList<String> {
    public String set(int i, String s) { writes++; super.set(i, s); throw new IllegalStateException(); }
  }
  static String fail() { calls++; throw new IllegalStateException(); }
  static void stop() { System.out.println("stop"); }
  public static void main(String[] args) {
    Object[] objects = {"old", null, null};
    Object[][] nested = new Object[110][1];
    String[] text = {null, "old"};
    int[] ints = {1};
    List<String> list = new ArrayList<>(Arrays.asList("old", "old"));
    List<String> immutable = Collections.singletonList("old");
    List<String> throwing = new ThrowingList();
    throwing.add("old");
    String local = "ready";
    stop();
    System.out.println(objects[0]+":"+objects[1]+":"+objects[2]+":"+nested[105][0]+":"+text[0]+":"+text[1].length()+":"+ints[0]
        +":"+list.get(0)+":"+list.get(1)+":"+immutable.get(0)+":"+calls+":"+throwing.get(0)+":"+writes);
  }
}`;
const pkg=resolve(process.argv[2]);
const manifest=JSON.parse(readFileSync(join(pkg,'plugin.json')));
const inputs=serverInputs();
const stage=realpathSync(mkdtempSync(join(tmpdir(),'lithe-set-value-')));
let backend,server,vm,dap;
try {
  const workspace=join(stage,'workspace'),project=join(workspace,'demo'),file=join(project,'src/Sample.java');
  mkdirSync(join(project,'src'),{recursive:true});
  writeFileSync(file,source);
  writeFileSync(join(project,'.project'),'<projectDescription><name>demo</name><buildSpec><buildCommand><name>org.eclipse.jdt.core.javabuilder</name></buildCommand></buildSpec><natures><nature>org.eclipse.jdt.core.javanature</nature></natures></projectDescription>');
  writeFileSync(join(project,'.classpath'),'<classpath><classpathentry kind="src" path="src"/><classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER"/><classpathentry kind="output" path="bin"/></classpath>');
  await runTool(join(inputs.jdkHome,'bin/javac'),['-g','-d',stage,file]);
  const rootUri=pathToFileURL(workspace).href;
  backend=new Client(join(pkg,manifest.backend.launch.path));
  await backend.request('initialize',{rootUri,capabilities:{experimental:{litheFunctions:{versions:[0]},litheLogging:{versions:[0]}}}});
  backend.notify('initialized',{});
  const params={serverID:'java',platform:{os:{darwin:'macos',win32:'windows'}[process.platform]??process.platform,arch:process.arch==='arm64'?'arm64':'x86_64'},settings:{languageServerHome:inputs.home},tools:inputs.tools};
  for(const key of ['stateDirectory','workspaceStateDirectory','logDirectory','temporaryDirectory']) {
    params[key]=join(stage,key);mkdirSync(params[key]);
  }
  const launch=await backend.request('lithe/function/invoke',{functionID:'java.resolveLaunch',operationID:'debug',params});
  const ready=Promise.withResolvers();
  server=new Client(answeredExecutable(launch,inputs),launch.arguments,{env:{...process.env,...launch.environment},notifications:(method,p)=>{
    if(method==='language/status'&&p.type==='ServiceReady')ready.resolve();
  }});
  await server.request('initialize',{processId:process.pid,rootUri,workspaceFolders:[{uri:rootUri,name:'workspace'}],capabilities:{},initializationOptions:launch.initializationOptions},120000);
  server.notify('initialized',{});
  const timer=setTimeout(()=>ready.reject(Error('JDT project import timed out')),120000);
  try{await ready.promise;}finally{clearTimeout(timer);}
  const {command}=manifest.debugAdapters[0].launch.endpoint;
  const port=await server.request('workspace/executeCommand',{command,arguments:[]});
  dap=new DebugClient(port);
  await dap.request('initialize',{adapterID:'java',linesStartAt1:true,columnsStartAt1:true,pathFormat:'path',supportsVariableType:true});
  vm=new Client(inputs.java,['-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:0','-cp',stage,'Sample']);
  let output='';
  vm.child.stdout.on('data',bytes=>{output+=bytes;});
  const signal=AbortSignal.timeout(30000);
  while(!output.includes('\n'))await once(vm.child.stdout,'data',{signal});
  const debugPort=Number(/address: (\d+)/.exec(output)?.[1]);
  assert.ok(debugPort,output);
  await dap.request('attach',{hostName:'127.0.0.1',port:debugPort,...manifest.debugAdapters[0].defaults});
  await dap.event('initialized');
  const line=source.split('\n').findIndex(s=>s.includes('println("stop"'))+1;
  await dap.request('setBreakpoints',{source:{path:file,name:'Sample.java'},breakpoints:[{line}]});
  await dap.request('configurationDone');
  const {threadId}=await dap.event('stopped');
  const {stackFrames}=await dap.request('stackTrace',{threadId});
  const frameId=stackFrames.find(f=>f.name.includes('main')).id;
  const {scopes}=await dap.request('scopes',{frameId});
  const variables=async variablesReference=>(await dap.request('variables',{variablesReference})).variables;
  const locals=await variables(scopes[0].variablesReference);
  // Changing the last requested frame must not change where the RHS runs.
  await dap.request('scopes',{frameId:stackFrames[0].id});
  const write=async (name,index,value)=>{
    const {variablesReference}=locals.find(v=>v.name===name);
    const rows=await variables(variablesReference);
    const row=rows.find(v=>v.name===String(index));
    assert.ok(row,JSON.stringify(rows));
    return dap.request('setVariable',{variablesReference,name:row.name,value});
  };
  const path=String.raw`C:\temp\new\"quoted\"`;
  await write('text',0,`"${path}"`);
  await write('text',1,'');
  await write('ints',0,'87');
  const object=await write('objects',0,'new Integer(3)');
  assert.match(object.type,/Integer$/);
  assert.ok((await variables(object.variablesReference)).some(v=>v.name==='value'&&v.value==='3'));
  assert.equal((await dap.request('evaluate',{expression:'local',frameId,context:'repl'})).result,'"ready"');
  await write('objects',1,'local');
  await write('objects',2,'42');
  const nested=locals.find(v=>v.name==='nested');
  const page=await dap.request('variables',{variablesReference:nested.variablesReference,filter:'indexed',start:100,count:10});
  const inner=page.variables.find(v=>v.name==='105');
  await dap.request('setVariable',{variablesReference:inner.variablesReference,name:'0',value:'local + "!"'});
  const list=await write('list',0,'"aaaaa"');
  assert.equal(list.value,'"aaaaa"');
  await write('list',1,'null');
  await assert.rejects(write('immutable',0,'"bad"'),/setVariable:/);
  await assert.rejects(write('throwing',0,'"once"'),/setVariable:/);
  await assert.rejects(write('objects',1,'Sample.fail()'),/setVariable:/);
  await assert.rejects(write('objects',1,'notDeclared'),/setVariable:/);
  await assert.rejects(write('ints',0,'Sample.fail()'),/setVariable:/);
  const closed=once(vm.child,'close',{signal:AbortSignal.timeout(60000)});
  await Promise.all([dap.request('continue',{threadId}),closed]);
  assert.equal(vm.child.exitCode,0,vm.stderr);
  assert.equal(output.trim().split('\n').at(-1),`3:ready:42:ready!:${path}:0:87:aaaaa:null:old:1:once:1`);
  console.log(output.trim().split('\n').at(-1));
}finally{
  dap?.socket.destroy();
  try{await vm?.close();}finally{
    try{await server?.close();}finally{
      try{await backend?.close();}finally{rmSync(stage,{recursive:true,force:true});}
    }
  }
}
