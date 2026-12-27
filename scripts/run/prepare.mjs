// Integration-test inputs only. Verify the same upstream pins as the release
// preparation script; keep all downloads and generated files in this checkout.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {cpSync,existsSync,mkdirSync,mkdtempSync,readFileSync,renameSync,rmSync,writeFileSync} from 'node:fs';
import {basename,dirname,join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {prepareTestJDK} from '../package/prepare-test-jdk.mjs';
import {buildExtensionBundles} from '../package/project-model-bundle.mjs';

const root=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
const stage=join(root,'.artifacts/run');
const pins=JSON.parse(readFileSync(join(root,'third_party/jdtls/manifest.json')));
const hash=path=>createHash('sha256').update(readFileSync(path)).digest('hex');
const tar=process.platform==='win32'?join(process.env.SystemRoot,'System32/tar.exe'):'tar';
function tool(command,args){return execFileSync(command,args,{stdio:['ignore','pipe','inherit'],timeout:180000,windowsHide:true});}
function download(url,sha){
 const path=join(stage,'downloads',`${sha}-${basename(new URL(url).pathname)}`);
 mkdirSync(dirname(path),{recursive:true});
 if(existsSync(path)&&hash(path)===sha)return path;
 const partial=`${path}.${process.pid}.partial`;
 try{
  tool('curl',['--fail','--silent','--show-error','--location','--proto','=https','--proto-redir','=https','--connect-timeout','20','--max-time','160','--retry','2','--retry-max-time','15','--output',partial,url]);
  assert.equal(hash(partial),sha,`Checksum: ${url}`);renameSync(partial,path);return path;
 }finally{rmSync(partial,{force:true});}
}
export function prepareRunPackage(backend){
 mkdirSync(stage,{recursive:true});
 const home=join(stage,`jdtls-${pins.archiveSHA256}`);
 if(!existsSync(join(home,'manifest.json'))){
  const work=mkdtempSync(join(stage,'jdtls-stage-'));
  try{
   tool(tar,['-xf',download(pins.archiveURL,pins.archiveSHA256),'-C',work]);
   const copy=(url,sha,path)=>{mkdirSync(dirname(path),{recursive:true});cpSync(download(url,sha),path);};
   copy(pins.licenseURL,pins.licenseSHA256,join(work,'LICENSE-EPL-2.0.txt'));
   copy(pins.lombokURL,pins.lombokSHA256,join(work,'lombok/lombok.jar'));
   copy(pins.lombokLicenseURL,pins.lombokLicenseSHA256,join(work,'lombok/LICENSE-MIT.txt'));
   const unpack=mkdtempSync(join(stage,'vsix-stage-'));
   try{
    tool(tar,['-xf',download(pins.javaDebugArchiveURL,pins.javaDebugArchiveSHA256),'-C',unpack]);
    const name=`com.microsoft.java.debug.plugin-${pins.javaDebugServerVersion}.jar`;
    mkdirSync(join(work,'java-debug'));cpSync(join(unpack,'extension/server',name),join(work,'java-debug',name));
    assert.equal(hash(join(work,'java-debug',name)),pins.javaDebugPluginSHA256);
    copy(pins.javaDebugLicenseURL,pins.javaDebugLicenseSHA256,join(work,'java-debug/LICENSE-EPL-1.0.txt'));
   }finally{rmSync(unpack,{recursive:true,force:true});}
   const tests=mkdtempSync(join(stage,'vsix-stage-'));
   try{
    tool(tar,['-xf',download(pins.javaTestArchiveURL,pins.javaTestArchiveSHA256),'-C',tests]);
    const manifest=JSON.parse(readFileSync(join(tests,'extension/package.json'))),bundles=[];
    mkdirSync(join(work,'java-test/extensions'),{recursive:true});mkdirSync(join(work,'java-test/runner'));
    for(const entry of manifest.contributes.javaExtensions){
     const name=basename(entry);if(existsSync(join(work,'plugins',name)))continue;
     cpSync(join(tests,'extension',entry),join(work,'java-test/extensions',name));bundles.push(name);
    }
    writeFileSync(join(work,'java-test/extensions.txt'),`${bundles.join('\n')}\n`);
    const runner='com.microsoft.java.test.runner-jar-with-dependencies.jar';
    cpSync(join(tests,'extension/server',runner),join(work,'java-test/runner',runner));
    assert.equal(hash(join(work,'java-test/runner',runner)),pins.javaTestRunnerSHA256);
    assert.equal(hash(join(work,'java-test/extensions',`com.microsoft.java.test.plugin-${pins.javaTestPluginVersion}.jar`)),pins.javaTestPluginSHA256);
    copy(pins.javaTestLicenseURL,pins.javaTestLicenseSHA256,join(work,'java-test/LICENSE-MIT.txt'));
   }finally{rmSync(tests,{recursive:true,force:true});}
   writeFileSync(join(work,'manifest.json'),JSON.stringify(pins));
   tool(process.execPath,[join(root,'scripts/package/jdtls-runtime-profile.mjs'),work]);
   renameSync(work,home);
  }finally{rmSync(work,{recursive:true,force:true});}
 }
 tool(process.execPath,[join(root,'scripts/package/jdtls-runtime-profile.mjs'),home]);
 const java=prepareTestJDK(),jdk=dirname(dirname(java));
 const pkg=mkdtempSync(join(stage,'package-'));
 try{
  const manifest=JSON.parse(readFileSync(join(root,'io.github.lithe-idea.java-support/plugin.json')));
  manifest.backend.launch.path=`bin/lithe-java-backend${process.platform==='win32'?'.exe':''}`;
  mkdirSync(join(pkg,'bin'));cpSync(backend,join(pkg,manifest.backend.launch.path));
  writeFileSync(join(pkg,'plugin.json'),JSON.stringify(manifest));
  for(const name of ['lombok','java-debug','java-test','manifest.json'])cpSync(join(home,name),join(pkg,'jdtls-extensions',name),{recursive:true});
  process.env.LITHE_JAVAC=join(jdk,'bin',process.platform==='win32'?'javac.exe':'javac');
  process.env.LITHE_JAR=join(jdk,'bin',process.platform==='win32'?'jar.exe':'jar');
  buildExtensionBundles(home,join(pkg,'jdtls-extensions'));
  return {pkg,home,java,jdk};
 }catch(error){rmSync(pkg,{recursive:true,force:true});throw error;}
}
