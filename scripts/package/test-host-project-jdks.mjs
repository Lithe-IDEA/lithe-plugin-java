// Offline after all pinned archives for the native platform have been placed in <cache>/<sha256>.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdirSync,mkdtempSync,rmSync,writeFileSync} from 'node:fs';
import {dirname,join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const root=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
const [hostArg,cacheArg]=process.argv.slice(2);
assert.ok(hostArg && cacheArg,'Usage: node scripts/package/test-host-project-jdks.mjs <host-checkout> <cache>|--generators-only');
const generatorsOnly=cacheArg==='--generators-only';
const host=resolve(hostArg),cache=generatorsOnly?'':resolve(cacheArg);
mkdirSync(join(root,'.artifacts'),{recursive:true});
const stage=mkdtempSync(join(root,'.artifacts/project-jdks-'));
try {
 const overlay=join(stage,'overlay.json');
 const replace={
  [join(host,'desktop/internal/pluginservice/zz_generator_jdks_test.go')]:join(root,'scripts/package/host-generator-jdks_test.go'),
 };
 if(!generatorsOnly) replace[join(host,'desktop/internal/pluginservice/zz_project_jdks_test.go')]=join(root,'scripts/package/host-project-jdks_test.go');
 writeFileSync(overlay,JSON.stringify({Replace:replace}));
 const output=execFileSync(join(host,'scripts/desktop/desktop-go.sh'),['test',`-overlay=${overlay}`,'-tags=dev','-count=1','-timeout=360s','-run','^TestProjectJDKs(ForGenerators|Structure|JavaFX)?$','-v','./internal/pluginservice'],{
  cwd:host,stdio:['ignore','pipe','inherit'],encoding:'utf8',timeout:420000,
  env:{...process.env,PROJECT_JDK_MANIFEST:join(root,'io.github.lithe-idea.java-support/plugin.json'),PROJECT_JDK_CACHE:cache},
 });
 process.stdout.write(output);
 assert.match(output,/^--- PASS: TestProjectJDKsForGenerators /m,'The host did not test generator JDK selection');
 assert.match(output,/^--- PASS: TestProjectJDKsStructure /m,'The host did not test project structure contributions');
 assert.match(output,/^--- PASS: TestProjectJDKsJavaFX /m,'The host did not test JavaFX templates');
 if(!generatorsOnly) assert.match(output,/^--- PASS: TestProjectJDKs /m,'The host did not run the project JDK overlay');
} finally {rmSync(stage,{recursive:true,force:true});}
