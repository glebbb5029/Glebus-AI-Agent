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
if(action==='resolve') {
  let reuse=false;
  if(process.argv[3]!=='fresh') {
    const url='https://api.github.com/repos/glebbb5029/Glebus-AI-Agent/releases/latest';
    const response=await fetch(url);
    if(!response.ok) throw Error(`Release lookup: ${response.status}`);
    const asset=(await response.json()).assets.find(a=>a.name===archive);
    if(asset) {
      const r=await fetch(asset.browser_download_url);
      if(!r.ok) throw Error(`Core download: ${r.status}`);
      const data=Buffer.from(await r.arrayBuffer());
      if('sha256:'+createHash('sha256').update(data).digest('hex')!==asset.digest) throw Error('Core digest mismatch');
      writeFileSync(join(target,archive),data); reuse=true;
    }
  }
  output('reuse',reuse); output('archive',archive); console.log(reuse?'Verified previous native core':'Native compilation required',id);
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
