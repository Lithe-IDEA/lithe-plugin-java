#!/usr/bin/env node
// Build the project model bundle and Java Debug fragment against the JDT LS release
// prepared by scripts/prepare-jdtls.sh, also pinned for managed installation.
// Other JDT LS releases need a new compatibility qualification. The jar is
// reproducible: entries are sorted and dated
// BUNDLE_DATE, so the same sources and JDK give the same bytes.
// Usage: node scripts/package/project-model-bundle.mjs <jdtls-home> <jdtls-extensions-dir>
import { execFileSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { createHash } from 'node:crypto';
import { delimiter, dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const BUNDLE_SOURCE = join(root, 'jdtls-extension/project-model');
export const BUNDLE_DIRECTORY = 'project-model';
export const BUNDLE_DATE = '2026-01-01T00:00:00Z';
// Keep the existing extension bytecode baseline; the complete verified
// language-service environment runs on Java 25.
const RELEASE = '17';

/** The bundle's jar name, from its manifest's symbolic name and version. */
export function bundleFileName(source = BUNDLE_SOURCE) {
  const manifest = readFileSync(join(source, 'META-INF/MANIFEST.MF'), 'utf8');
  const name = /^Bundle-SymbolicName:\s*([^;\s]+)/m.exec(manifest)?.[1];
  const version = /^Bundle-Version:\s*(\S+)/m.exec(manifest)?.[1];
  if (!name || !version) throw new Error('The bundle manifest names no symbolic name or version');
  return `${name}_${version}.jar`;
}

function tool(name) {
  const override = process.env[`LITHE_${name.toUpperCase()}`];
  if (override) return override;
  const home = process.env.JAVA_HOME;
  const candidate = home && join(home, 'bin', process.platform === 'win32' ? `${name}.exe` : name);
  return candidate && existsSync(candidate) ? candidate : name;
}

// JDT LS 1.61 is compiled for Java 21; an older javac cannot read its classes.
const MINIMUM_JAVAC = 21;

function checkedJavac() {
  const javac = tool('javac');
  const output = execFileSync(javac, ['-version'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 30_000 });
  const major = Number(/javac (?:1\.)?(\d+)/.exec(output)?.[1]);
  if (!(major >= MINIMUM_JAVAC)) {
    throw new Error(`${javac} reports "${output.trim()}"; the project model bundle needs javac ${MINIMUM_JAVAC} or later to read the JDT LS classes. Set JAVA_HOME or LITHE_JAVAC to a JDK ${MINIMUM_JAVAC}+.`);
  }
  return javac;
}

function sources(directory) {
  const found = [];
  for (const name of readdirSync(directory).sort()) {
    const path = join(directory, name);
    if (statSync(path).isDirectory()) found.push(...sources(path));
    else if (name.endsWith('.java')) found.push(path);
  }
  return found;
}

function buildBundle(source, descriptor, output, classpath, work, release, javac) {
  const classes = join(work, descriptor);
  mkdirSync(classes);
  execFileSync(javac, ['--release', release, '-encoding', 'UTF-8', '-proc:none', '-Xlint:all,-options,-serial', '-Werror', '-classpath', classpath.join(delimiter), '-d', classes, ...sources(join(source, 'src'))], { stdio: ['ignore', 'inherit', 'inherit'], timeout: 180_000 });
  cpSync(join(source, descriptor), join(classes, descriptor));
  mkdirSync(output, { recursive: true });
  const jar = join(output, bundleFileName(source));
  rmSync(jar, { force: true });
  execFileSync(tool('jar'), ['--create', '--file', jar, '--manifest', join(source, 'META-INF/MANIFEST.MF'), `--date=${BUNDLE_DATE}`, '-C', classes, '.'], { stdio: ['ignore', 'inherit', 'inherit'], timeout: 60_000 });
  return jar;
}

/** Compile the plugin's two extensions against the exact packaged inputs. */
export function buildExtensionBundles(jdtlsHome, extensionsDirectory) {
  const plugins = join(jdtlsHome, 'plugins');
  if (!existsSync(plugins)) throw new Error(`No JDT LS plugins folder at ${plugins}`);
  const work = mkdtempSync(join(tmpdir(), 'lithe-jdtls-'));
  try {
    const classpath = readdirSync(plugins).filter(name => name.endsWith('.jar')).sort().map(name => join(plugins, name));
    const javac = checkedJavac();
    const debug = resolve(extensionsDirectory, 'java-debug');
    const pins = JSON.parse(readFileSync(join(root, 'third_party/jdtls/manifest.json')));
    const host = join(debug, `com.microsoft.java.debug.plugin-${pins.javaDebugServerVersion}.jar`);
    if (createHash('sha256').update(readFileSync(host)).digest('hex') !== pins.javaDebugPluginSHA256) {
      throw new Error('Unexpected Java Debug bundle');
    }
    const core = `lib/com.microsoft.java.debug.core-${pins.javaDebugServerVersion}.jar`;
    execFileSync(tool('jar'), ['--extract', '--file', host, core], { cwd: work, timeout: 60_000 });
    return [
      buildBundle(BUNDLE_SOURCE, 'plugin.xml', join(extensionsDirectory, BUNDLE_DIRECTORY), classpath, work, RELEASE, javac),
      buildBundle(join(root, 'jdtls-extension/debug'), 'fragment.xml', debug, [...classpath, host, join(work, core)], work, '21', javac),
    ];
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const [jdtlsHome, destination] = process.argv.slice(2);
  if (!jdtlsHome || !destination) {
    process.stderr.write('Usage: node scripts/package/project-model-bundle.mjs <jdtls-home> <jdtls-extensions-dir>\n');
    process.exit(2);
  }
  for (const jar of buildExtensionBundles(resolve(jdtlsHome), resolve(destination))) {
    process.stdout.write(`${relative(process.cwd(), jar).split(sep).join('/')}\n`);
  }
}
