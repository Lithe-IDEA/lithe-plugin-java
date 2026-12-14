// node scripts/compiler/test-editor-actions.mjs <package> <host checkout>
// The overlay belongs to this plugin. It starts the real JDT LS through the host Core.
import {runTool} from './process.mjs';
import {mkdirSync,mkdtempSync,readFileSync,realpathSync,rmSync,writeFileSync} from 'node:fs';
import {join,resolve} from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {Client} from '../package/lsp-client.mjs';
import {answeredExecutable,serverInputs} from '../package/jdtls-test-inputs.mjs';

const pkg=resolve(process.argv[2]), host=resolve(process.argv[3]);
const root=fileURLToPath(new URL('../../',import.meta.url));
const out=join(root,'.artifacts/editor-actions');
mkdirSync(out,{recursive:true});
const manifest=JSON.parse(readFileSync(join(pkg,'plugin.json')));
const inputs=serverInputs();
const source=`import java.util.Set;
public class Sample {
    private String name;
    private LocalDate date;
    int doubleIt(int n) { return n + n; }
    private ArrayLis items;
}
`;
// The workspace itself must not be below the repository's ignored .artifacts tree.
const stage=realpathSync(mkdtempSync(join(root,'editor-actions-run-')));
let backend;
try {
  const workspace=join(stage,'workspace'), project=join(workspace,'demo'), file=join(project,'src/Sample.java');
  mkdirSync(join(project,'src'),{recursive:true});
  writeFileSync(file,source);
  writeFileSync(join(project,'.project'),'<projectDescription><name>demo</name><buildSpec><buildCommand><name>org.eclipse.jdt.core.javabuilder</name></buildCommand></buildSpec><natures><nature>org.eclipse.jdt.core.javanature</nature></natures></projectDescription>');
  writeFileSync(join(project,'.classpath'),'<classpath><classpathentry kind="src" path="src"/><classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER"/><classpathentry kind="output" path="bin"/></classpath>');
  const rootUri=pathToFileURL(workspace).href;
  backend=new Client(join(pkg,manifest.backend.launch.path));
  await backend.request('initialize',{rootUri,capabilities:{experimental:{litheFunctions:{versions:[0]},litheLogging:{versions:[0]}}}});
  backend.notify('initialized',{});
  const params={serverID:'java',platform:{os:{darwin:'macos',win32:'windows'}[process.platform]??process.platform,arch:process.arch==='arm64'?'arm64':'x86_64'},settings:{languageServerHome:inputs.home},tools:inputs.tools};
  for(const key of ['stateDirectory','workspaceStateDirectory','logDirectory','temporaryDirectory']) {
    params[key]=join(stage,key);mkdirSync(params[key]);
  }
  const launch=await backend.request('lithe/function/invoke',{functionID:'java.resolveLaunch',operationID:'editor',params});
  const config=join(stage,'session.json'), overlay=join(stage,'overlay.json');
  writeFileSync(config,JSON.stringify({providerId:'java',pluginId:manifest.id,rootUri,workingDirectory:workspace,
    executablePath:answeredExecutable(launch,inputs),arguments:launch.arguments,environment:launch.environment,
    initializationOptions:launch.initializationOptions,workspaceConfiguration:launch.workspaceConfiguration,
    initializeTimeoutMilliseconds:90000,requestTimeoutMilliseconds:30000,shutdownTimeoutMilliseconds:5000}));
  const test='desktop/internal/workbench/plugin_editor_actions_test.go';
  writeFileSync(overlay,JSON.stringify({Replace:{[join(host,test)]:join(root,'e2e/host',test)}}));
  const args=['scripts/desktop/desktop-go.sh','test','-overlay',overlay,'-tags','dev vivahead lithevisual',
    './internal/workbench','-run','^TestPluginEditorActions$','-v','-count=1','-timeout=180s'];
  const result=await runTool(process.env.LITHE_TEST_BASH??'bash',args,{cwd:host,timeout:600000,
    env:{...process.env,LITHE_JAVA_EDITOR_SESSION:config,LITHE_JAVA_EDITOR_OUTPUT:out}});
  process.stdout.write(result);
  await runTool(join(inputs.jdkHome,'bin',process.platform==='win32'?'javac.exe':'javac'),
    ['-proc:none','-d',stage,join(stage,'Sample.java')],{cwd:stage,timeout:30000});
  console.log('Edited Sample.java compiled successfully.');
} finally {
  try {await backend?.close();} finally {rmSync(stage,{recursive:true,force:true});}
}
