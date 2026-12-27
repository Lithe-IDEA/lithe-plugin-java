import assert from 'node:assert/strict';
import test from 'node:test';
import {Client,hostRequestError} from './lsp-client.mjs';

const request='lithe/host/languageServer/request';

test('only a timed-out language server request reports the SDK timeout', {timeout:5000}, async()=>{
 // A silent peer deterministically exercises the real request deadline without
 // starting JDT or depending on whether the runner has warmed its caches.
 const peer={next:1,pending:new Map(),stderr:'diagnostic',send(){}};
 await assert.rejects(Client.prototype.request.call(peer,'workspace/executeCommand',{},10), error=>{
  assert.deepEqual(hostRequestError(request,error),{
   code:-32015,message:'Language server request timed out',data:{code:'plugin.host.timeout'}
  });
  assert.equal(hostRequestError('lithe/host/documents/save',error).code,-32603);
  assert.equal(hostRequestError(request,Error(error.message)).code,-32603);
  return true;
 });
 assert.equal(peer.pending.size,0);
});
