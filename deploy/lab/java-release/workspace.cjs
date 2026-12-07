// Runner state is opaque to the host and is restored only in the next job sandbox.
const fs = require('node:fs');
const path = require('node:path');
const zlib = require('node:zlib');
const root = '/sandbox', budget = 96 * 1024 * 1024;
function save(continuation) {
  if (!continuation || typeof continuation.steps !== 'object') throw Error('Missing runner continuation');
  const entries=[];
  let bytes=0;
  function visit(dir) {
    for(const name of fs.readdirSync(path.join(root,dir))){
      const rel=path.join(dir,name), file=path.join(root,rel), st=fs.lstatSync(file);
      if(entries.length>=65536)throw Error('Workspace exceeds checkpoint file count');
      const item={rel,mode:st.mode & 0o777};
      entries.push(item);
      if(st.isDirectory()){item.type='dir';visit(rel);}
      else if(st.isSymbolicLink()){item.type='link';item.target=fs.readlinkSync(file);}
      else if(st.isFile()){
        bytes+=st.size;if(bytes>budget)throw Error('Workspace exceeds checkpoint size');
        item.type='file';item.body=fs.readFileSync(file).toString('base64');
      }else throw Error('Unsupported workspace entry: '+rel);
    }
  }
  visit('');
  const body=zlib.gzipSync(JSON.stringify({version:1,continuation,entries}));
  fs.writeFileSync('/tmp/playlet-checkpoint.tgz',body,{mode:0o600});
}
function restore(){
  const {version,entries,continuation}=JSON.parse(zlib.gunzipSync(fs.readFileSync('/tmp/playlet-restore.tgz'),{maxOutputLength:2*budget}));
  if(version!==1||!Array.isArray(entries)||entries.length>65536||!continuation)throw Error('Invalid job checkpoint');
  const dirs=new Set(['.']),modes=[];
  for(const item of entries){
    const rel=item.rel;
    if(typeof rel!=='string'||rel.split('/').some(p=>!p||p==='.'||p==='..')||!dirs.has(path.dirname(rel)))throw Error('Invalid workspace checkpoint path');
    const file=path.join(root,rel);
    const existing=fs.lstatSync(file,{throwIfNoEntry:false});
    if(existing && !(existing.isDirectory() && item.type==='dir')){
      if(existing.isDirectory())throw Error('Conflicting workspace directory: '+rel);
      fs.unlinkSync(file);
    }
    if(item.type==='dir'){if(!existing)fs.mkdirSync(file,{mode:0o700});dirs.add(rel);modes.push([file,item.mode]);}
    else if(item.type==='file'){fs.writeFileSync(file,Buffer.from(item.body,'base64'),{flag:'wx',mode:0o600});fs.chmodSync(file,item.mode&0o777);}
    else if(item.type==='link'){fs.symlinkSync(item.target,file);}
    else throw Error('Invalid workspace checkpoint entry');
  }
  for(const [dir,mode] of modes.reverse())fs.chmodSync(dir,mode&0o777);
  return continuation;
}
module.exports={save,restore};
