import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

const git = (...args) => execFileSync('git', args, { encoding: 'utf8', maxBuffer: 8 << 20 }).trim();
const out = resolve('target/hermesh-sdk');
const checksum = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const clean = () => {
  if (git('status', '--porcelain')) throw new Error('SDK builds require a clean checkout');
};
clean();
mkdirSync(out, { recursive: true });
const manifest = { commit: git('rev-parse', 'HEAD'), packages: {} };
const previous = existsSync(out + '/manifest.json')
  ? JSON.parse(readFileSync(out + '/manifest.json', 'utf8')).packages : {};
const formats = ['docx', 'pptx', 'xlsx'];
const tools = ['bun', 'rustc', 'wasm-pack', 'wasm-opt'].map(tool =>
  execFileSync(tool, ['--version'], { encoding: 'utf8' })).join('\n');

for (const group of ['fonts', ...formats]) {
  const names = group === 'fonts' ? ['fonts-latin', 'fonts'] : [group, group + '-i18n', group + '-react'];
  const exclude = formats.filter(f => f !== group).flatMap(f =>
    [f, f + '-i18n', f + '-react'].map(name => ':(exclude)packages/' + name));
  const inputs = git('ls-files', '-s', '--', '.', ...exclude);
  const key = createHash('sha256').update(tools).update(inputs).digest('hex');
  const cached = names.every(name => previous[name]?.key === key &&
    existsSync(out + '/' + name + '.tgz') && checksum(out + '/' + name + '.tgz') === previous[name].sha256);
  if (group === 'fonts' || !cached) {
    // The desktop SDK does not ship through Cloudflare Pages.
    const env = group === 'docx'
      ? { ...process.env, CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '16', CARGO_PROFILE_RELEASE_LTO: 'false' }
      : process.env;
    execFileSync('bun', ['run', 'build:' + group], { stdio: 'inherit', env });
  }
  for (const name of names) {
    const cwd = resolve('packages', name);
    const { version } = JSON.parse(readFileSync(cwd + '/package.json', 'utf8'));
    const file = out + '/' + name + '.tgz';
    if (!cached) {
      execFileSync('bun', ['pm', 'pack', '--ignore-scripts', '--destination', out], { cwd });
      renameSync(out + '/betteroffice-' + name + '-' + version + '.tgz', file);
    }
    manifest.packages[name] = { version, sha256: checksum(file), key };
    console.log(name, cached ? 'cached' : 'built');
  }
}
clean();
writeFileSync(out + '/manifest.json', JSON.stringify(manifest, null, 2) + '\n');
