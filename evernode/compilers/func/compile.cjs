// Compiles a FunC contract folder with the pinned toolchain and checks the result.
//
//   node compile.cjs CONTRACT_DIR OUT.boc
//
// The folder's PINNED.json names its sources in compile order and the code hash they
// must give. Any other hash is an error, and nothing is written. The code goes to
// OUT.boc; its hash and the compiler's versions go to stdout as JSON.
const fs = require('fs');
const path = require('path');
const {compileFunc} = require('@ton-community/func-js');
const {Cell} = require('@ton/core');

async function main() {
  const [contract, out] = process.argv.slice(2);
  if (!contract || !out) throw Error('usage: node compile.cjs CONTRACT_DIR OUT.boc');
  const pinned = JSON.parse(fs.readFileSync(path.join(contract, 'PINNED.json'), 'utf8'));
  const result = await compileFunc({
    targets: pinned.sources,
    sources: file => fs.readFileSync(path.join(contract, file), 'utf8'),
  });
  if (result.status !== 'ok') throw Error(result.message);
  const code = Cell.fromBase64(result.codeBoc);
  const codeHash = code.hash().toString('hex');
  if (codeHash !== pinned.codeHash) {
    throw Error(`the contract compiles to ${codeHash}, but its PINNED.json pins ${pinned.codeHash}`);
  }
  // Without the optional CRC, as the contracts' tools write every cell.
  fs.writeFileSync(out, code.toBoc({idx: false, crc32: false}));
  console.log(JSON.stringify({
    codeHash,
    codeHashBase64: code.hash().toString('base64'),
    compiler: require('@ton-community/func-js/package.json').version,
    compilerBinary: require('@ton-community/func-js-bin/package.json').version,
  }));
}

main().catch(error => {
  console.error(String(error && error.message ? error.message : error));
  process.exit(1);
});
