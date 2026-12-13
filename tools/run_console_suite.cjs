const {realpathSync} = require('node:fs');
const {run} = require('node:test');
const {tap} = require('node:test/reporters');

const file = realpathSync(process.argv[2]);
const results = run({files: [file]});
let passed = false;
let successful = false;

results.on('data', ({type, data}) => {
    // Registered tests carry the entry file. The runner's synthetic
    // file wrapper can pass even when the child registers no tests.
    if (type === 'test:pass' && data.entryFile === file && data.file === file &&
        data.details.type === 'test' && !data.skip && !data.todo) {
        passed = true;
    }
    if (type === 'test:summary' && !data.entryFile) {
        successful = data.success;
    }
});
results.on('end', () => {
    process.exitCode = successful && passed ? 0 : 1;
});
results.compose(tap).pipe(process.stdout);
