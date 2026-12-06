// Compiles a FunC contract folder with the pinned toolchain.
//
//   node compile.cjs CONTRACT_DIR OUT.boc
//
// A folder with a PINNED.json compiles the sources it names, in that order, and must give
// the code hash it pins: any other hash is an error, and nothing is written. A folder
// without one, such as the elector's, which a validator may replace, compiles
// contracts/stdlib.fc first and then its other contracts/*.fc by name, and no hash is
// checked. The code goes to OUT.boc; its hash and the compiler's versions go to stdout
// as JSON.
const fs = require('fs');
const path = require('path');
const {compileFunc} = require('@ton-community/func-js');
const {Cell} = require('@ton/core');

// The sources in compile order, and the code hash they must give: null when none is pinned.
function plan(contract) {
  const manifest = path.join(contract, 'PINNED.json');
  if (fs.existsSync(manifest)) {
    const pinned = JSON.parse(fs.readFileSync(manifest, 'utf8'));
    return {sources: pinned.sources, pin: pinned.codeHash};
  }
  const names = fs.readdirSync(path.join(contract, 'contracts')).filter(name => name.endsWith('.fc')).sort();
  if (!names.length) throw Error(`${contract} has no contracts/*.fc to compile`);
  const ordered = [...names.filter(name => name === 'stdlib.fc'), ...names.filter(name => name !== 'stdlib.fc')];
  return {sources: ordered.map(name => `contracts/${name}`), pin: null};
}

async function main() {
  const [contract, out] = process.argv.slice(2);
  if (!contract || !out) throw Error('usage: node compile.cjs CONTRACT_DIR OUT.boc');
  const {sources, pin} = plan(contract);
  const result = await compileFunc({
    targets: sources,
    sources: file => fs.readFileSync(path.join(contract, file), 'utf8'),
  });
  if (result.status !== 'ok') throw Error(result.message);
  const code = Cell.fromBase64(result.codeBoc);
  const codeHash = code.hash().toString('hex');
  if (pin !== null && codeHash !== pin) {
    throw Error(`the contract compiles to ${codeHash}, but its PINNED.json pins ${pin}`);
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
