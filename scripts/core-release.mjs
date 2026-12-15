import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {readFileSync,writeFileSync,mkdirSync,readdirSync,appendFileSync} from 'node:fs';
import {join,relative,sep} from 'node:path';
const version=JSON.parse(readFileSync('package.json')).version;
const target='dist-app';
mkdirSync(target,{recursive:true});
// Only native inputs affect compatibility. Read Git blobs, not CRLF-converted Windows files.
const git=(...args)=>execFileSync('git',args,{maxBuffer:32*1024*1024});
export function identity(files) {
  const hash=createHash('sha256').update('glebus-win-x64-v1');
  for(let [path,bytes] of files) {
    if(path==='src-tauri/Cargo.toml') bytes=bytes.toString().replace(/^version = "[0-9.]+"/m,'version = "APP"');
    if(path==='src-tauri/tauri.conf.json') {const cfg=JSON.parse(bytes); delete cfg.version; bytes=JSON.stringify(cfg);}
    hash.update(path+'\0').update(createHash('sha256').update(bytes).digest());
  }
  return hash.digest('hex');
}
const id=identity(git('ls-files','-z','src-tauri').toString().split('\0').filter(Boolean).map(p=>[p,git('show',':'+p)]));
const archive=`core-${id}.zip`;
const output=(k,v)=>process.env.GITHUB_OUTPUT ? appendFileSync(process.env.GITHUB_OUTPUT,`${k}=${v}\n`) : console.log(k,v);
const action=process.argv[2];
const branch='refs/heads/build-cache';
const sha=data=>createHash('sha256').update(data).digest('hex');
function cacheHead() {
  if(!git('ls-remote','--heads','origin',branch).length) return null;
  git('fetch','--quiet','--no-tags','--depth=1','origin',branch);
  return git('rev-parse','FETCH_HEAD').toString().trim();
}
if(action==='resolve') {
  const head=process.argv[3]==='fresh'?null:cacheHead();
  let reuse=false;
  if(head && git('ls-tree','--name-only',head,'--',archive).length) {
    const data=git('show',head+':'+archive);
    const expected=git('show',head+':'+archive+'.sha256').toString().trim();
    if(sha(data)!==expected) throw Error('Cached native core digest mismatch');
    writeFileSync(join(target,archive),data);
    reuse=true;
  }
  output('reuse',reuse); output('archive',archive);
  console.log(reuse?'Verified native core from build-cache':'Native compilation required',id);
} else if(action==='store') {
  // An isolated Git tree: no working tree switch, no source or local settings in the cache.
  const head=cacheHead();
  const data=readFileSync(join(target,archive));
  const put=(args,input)=>execFileSync('git',args,{input}).toString().trim();
  const blob=bytes=>put(['hash-object','-w','--stdin'],bytes);
  const tree=put(['mktree'], '100644 blob '+blob(data)+'\t'+archive+'\n100644 blob '+blob(sha(data)+'\n')+'\t'+archive+'.sha256\n');
  if(head && git('rev-parse',head+'^{tree}').toString().trim()===tree) process.exit(0);
  const commit=put(['-c','user.name=Glebus Build','-c','user.email=build@users.noreply.github.com','commit-tree',tree,...(head?['-p',head]:[]),'-m','Store Windows core '+id]);
  git('push','origin',commit+':'+branch);
} else if(action==='pack') {
  const files={};
  function visit(dir){for(const item of readdirSync(dir,{withFileTypes:true})) {
    const path=join(dir,item.name);
    if(item.isDirectory()) visit(path);
    else if(item.isFile()) files['/'+relative('dist',path).split(sep).join('/')]=readFileSync(path).toString('base64');
    else throw Error('Unexpected link: '+path);
  }}
  visit('dist');
  for(const page of ['hub','chat','overlay']) if(!files[`/${page}.html`]) throw Error('Missing '+page);
  const bundle=JSON.stringify({schema:1,version,files});
  if(bundle.length>33554432) throw Error('UI bundle too large');
  writeFileSync(join(target,'Glebus.ui'),bundle);
  console.log('Packed',version,Object.keys(files).length,'UI files');
}
