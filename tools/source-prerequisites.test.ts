import { afterEach, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
const roots: string[] = [];
afterEach(() => { for (const root of roots.splice(0)) rmSync(root, {recursive:true, force:true}); });
function fixture(os="Linux") {
  mkdirSync("tmp", {recursive:true});
  const root=resolve(mkdtempSync("tmp/prerequisite-test.")); roots.push(root);
  const bin=`${root}/bin`;
  mkdirSync(bin,{recursive:true});
  const exe=(path:string, body:string)=>writeFileSync(path,`#!/bin/bash\n${body}\n`,{mode:0o755});
  exe(`${bin}/uname`, `echo ${os}`);
  for(const cmd of ['cc','cargo','rustc','just','jq']) exe(`${bin}/${cmd}`,':');
  const preflight=()=>Bun.spawnSync(['bash','-c','source tools/source-prerequisites.sh; source_prerequisites'],{env:{...process.env, PATH:`${bin}:${process.env.PATH}`}});
  return {root,bin,exe,preflight};
}
test('installed tools pass on Linux and Darwin',()=>{
 expect(fixture().preflight().exitCode).toBe(0);
 expect(fixture('Darwin').preflight().exitCode).toBe(0);
});

test('unsupported OS fails',()=>{
 expect(fixture('FreeBSD').preflight().stderr.toString()).toContain('unsupported');
});

test('missing required programs are actionable, not shell failures',()=>{
 const f=fixture();
 const r=Bun.spawnSync(['bash','-c','source tools/source-prerequisites.sh; command() { if [ "$2" = jq ]; then return 1; else builtin command "$@"; fi; }; source_prerequisites'],{env:{...process.env,PATH:f.bin+':'+process.env.PATH}});
 expect(r.exitCode).not.toBe(0);expect(r.stderr.toString()).toContain('source install requires jq');
});

test('source recipes preflight before Cargo or installed-binary mutation',()=>{
 const f=fixture(); const just=Bun.which('just')!;
 f.exe(`${f.bin}/just`,`echo "$*" >> '${f.root}/just.log'; echo 'missing prerequisite' >&2; exit 17`);
 mkdirSync(`${f.root}/prefix/bin`,{recursive:true});writeFileSync(`${f.root}/prefix/bin/mag-plugin`,'keep');
 const env={...process.env,PATH:f.bin+':'+process.env.PATH,PREFIX:f.root+'/prefix',HOME:f.root+'/home'};
 const r=Bun.spawnSync([just,'install','nefor','source'],{env});expect(r.exitCode).not.toBe(0);expect(r.stderr.toString()).toContain('missing prerequisite');expect(readFileSync(`${f.root}/prefix/bin/mag-plugin`,'utf8')).toBe('keep');
 const revision=Bun.spawnSync(['git','rev-parse','HEAD']).stdout.toString().trim();
 expect(Bun.spawnSync([just,'install','source',revision,'nefor',f.root+'/engine',f.root+'/plugins',f.root+'/target'],{env}).exitCode).not.toBe(0);
 expect(readFileSync(`${f.root}/just.log`,'utf8')).toBe('check source-install\ncheck source-install\n');
});

test('tool diagnostics reject unusable Rust without auto-install',()=>{
 const f=fixture();f.exe(`${f.bin}/rustc`,'[ "$RUSTUP_AUTO_INSTALL" = 0 ] && [ -n "$RUSTUP_TOOLCHAIN" ] || exit 99; exit 1');expect(f.preflight().stderr.toString()).toContain('usable installed Rust toolchain required');
});
