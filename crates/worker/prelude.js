// Evaluate this installer once in a fresh VM. Only the locale flag crosses
// the boundary. The user's code and arguments are supplied separately.
(english => {
  'use strict';
  const message = (zh, en) => english ? en : zh;
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  const encode = value => {
    // Convert code points directly. A percent-escaped copy and millions of
    // regular-expression matches would exhaust the worker on long CJK input.
    const s=String(value), chunks=[];
    let out='', n=0, bits=0, length=0;
    const emit = byte => {
      if(++length>3145728) throw Error(message('输入过长，编码后将超过 4 MiB。', 'Encoded output would exceed 4 MiB.'));
      n=(n<<8)|byte;
      bits+=8;
      while(bits>=6) {
        bits-=6;
        out+=alphabet[(n>>bits)&63];
      }
      if(out.length>=16384){chunks.push(out);out=''}
    };
    for (let i=0; i<s.length; i++) {
      const p=s.codePointAt(i);
      if(p<128) emit(p);
      else if(p<2048) {emit(192|(p>>6));emit(128|(p&63))}
      else if(p>=0xd800 && p<=0xdfff) throw Error(message('输入不是有效的 Unicode 文字。', 'The input contains invalid Unicode.'));
      else if(p<65536){emit(224|(p>>12));emit(128|((p>>6)&63));emit(128|(p&63))}
      else {
        i++;
        emit(240|(p>>18));emit(128|((p>>12)&63));emit(128|((p>>6)&63));emit(128|(p&63));
      }
    }
    if(bits) out+=alphabet[(n<<(6-bits))&63]+(bits===2?'==':'=');
    chunks.push(out);
    return chunks.join('');
  };
  const decode = s => {
    const data=String(s).replace(/\s+/g,'');
    if (!/^[A-Za-z0-9+/]*={0,2}$/.test(data) || data.length%4 !== 0) throw Error(message('Base64 格式无效。', 'Invalid Base64.'));
    const chunks=[], codepoints=[];
    const invalid=()=>{throw Error(message('解码结果不是有效的 UTF-8 文字。', 'Decoded text is not valid UTF-8.'))};
    let bits=0, n=0, remaining=0, min=0, point=0;
    for (let i=0;i<data.length && data[i]!=='=';i++) {
      n=(n<<6)|alphabet.indexOf(data[i]); bits+=6;
      if (bits<8) continue;
      bits-=8;
      const byte=(n>>bits)&255;
      if (remaining) {
        if((byte&192)!==128) invalid();
        point=(point<<6)|(byte&63);
        if(--remaining) continue;
        if(point<min || point>0x10ffff || (point>=0xd800 && point<=0xdfff)) invalid();
      } else if(byte<128) point=byte;
      else if(byte>=194 && byte<224){remaining=1;min=128;point=byte&31;continue}
      else if(byte>=224 && byte<240){remaining=2;min=2048;point=byte&15;continue}
      else if(byte>=240 && byte<245){remaining=3;min=65536;point=byte&7;continue}
      else invalid();
      codepoints.push(point);
      if(codepoints.length===8192){chunks.push(String.fromCodePoint(...codepoints));codepoints.length=0}
    }
    if ((n & ((1<<bits)-1))!==0) throw Error(message('Base64 填充无效。', 'Invalid Base64 padding.'));
    if (remaining) invalid();
    chunks.push(String.fromCodePoint(...codepoints));
    return chunks.join('');
  };
  const pretty = (text,compact) => {
    try { JSON.parse(text) } catch { throw Error(message('JSON 格式无效。', 'Invalid JSON.')) }
    const tokens=String(text).match(/"(?:[^"\\]|\\.)*"|[\[\]{},:]|[^\s\[\]{},:"]+/gu);
    let out='', depth=0;
    const line=()=>compact?'':'\n'+'  '.repeat(depth);
    for(let i=0;i<tokens.length;i++){
      const t=tokens[i];
      if(t==='{'||t==='['){
        if(++depth>256) throw Error(message('JSON 嵌套超过 256 层。', 'JSON nesting exceeds 256 levels.'));
        out+=t;
        if(!['}',']'].includes(tokens[i+1])) out+=line();
      } else if(t==='}'||t===']'){
        depth--;
        if(!['{','['].includes(tokens[i-1])) out+=line();
        out+=t;
      } else if(t===',') out+=','+line();
      else if(t===':') out+=compact?':':': ';
      else out+=t;
      if(out.length>4194304) throw Error(message('输出超过 4 MiB。', 'Output exceeds 4 MiB.'));
    }
    return out;
  };
  globalThis.base64=Object.freeze({encode,decode});
  globalThis.json=Object.freeze({format:s=>pretty(s,false),compact:s=>pretty(s,true)});
})
