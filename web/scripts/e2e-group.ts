// The groups the browser tests are split into on CI, one runner each.
//   bun scripts/e2e-group.ts <group> [playwright arguments]   runs a group
//   bun scripts/e2e-group.ts --check                          fails unless every test is in exactly one
import { spawn } from 'node:child_process';

// The sizes with a group of their own for their layout tests.
const SIZES = ['1920x1080', '1440x900-zoom200', '1440x900', '390x844', '768x1024', '1024x768'];
// The other tests are halved, about equal in time: those of a size without a group of its own
// (layout at 1280x800 and in the tall windows), and those of no size. A new test lands in one of
// the two by its title, without being listed.
const SIZED = String.raw`at \d+x\d+[\w-]*,`;

const GROUPS: Record<string, string[]> = {
	...Object.fromEntries(SIZES.map((size) => [size, ['--grep', `at ${size},`]])),
	'rest-1': ['--grep', `(?!at (${SIZES.join('|')}),)${SIZED}`],
	'rest-2': ['--grep-invert', SIZED]
};

// The arguments go to Playwright as they are, through no shell.
const playwright = (args: string[], stdio: 'inherit' | 'pipe') =>
	spawn(process.execPath, ['x', 'playwright', 'test', ...args], { stdio });

interface Suite {
	suites?: Suite[];
	specs?: { id: string; file: string; line: number; title: string }[];
}

/** The tests Playwright would run with these arguments: id to where it is and what it is called. */
async function list(args: string[]): Promise<Map<string, string>> {
	const child = playwright(['--list', '--reporter=json', ...args], 'pipe');
	let out = '';
	let err = '';
	child.stdout!.setEncoding('utf8').on('data', (text) => (out += text));
	child.stderr!.setEncoding('utf8').on('data', (text) => (err += text));
	const code = await new Promise((done) => child.on('close', done));
	if (code !== 0) throw new Error(`playwright test --list ${args.join(' ')} failed:\n${out}${err}`);
	const tests = new Map<string, string>();
	const walk = (suite: Suite) => {
		for (const s of suite.specs ?? []) tests.set(s.id, `${s.file}:${s.line} ${s.title}`);
		suite.suites?.forEach(walk);
	};
	(JSON.parse(out) as { suites: Suite[] }).suites.forEach(walk);
	return tests;
}

async function check() {
	const names = Object.keys(GROUPS);
	const [all, ...groups] = await Promise.all([[], ...Object.values(GROUPS)].map(list));
	const wrong: string[] = [];
	for (const [id, test] of all) {
		const found = names.filter((_, i) => groups[i].has(id));
		if (found.length === 1) continue;
		wrong.push(`${test}: in ${found.length ? found.join(' and ') : 'no group'}`);
	}
	if (wrong.length) {
		console.error(wrong.join('\n'));
		process.exitCode = 1;
		return;
	}
	const counts = names.map((name, i) => `${name} ${groups[i].size}`).join(', ');
	console.log(`${all.size} tests, each in one group: ${counts}`);
}

const [name, ...rest] = process.argv.slice(2);
if (name === '--check') await check();
else if (name && Object.hasOwn(GROUPS, name))
	playwright([...GROUPS[name], ...rest], 'inherit').on('close', (code) => {
		process.exitCode = code ?? 1;
	});
else {
	console.error(`unknown group '${name ?? ''}'; the groups are ${Object.keys(GROUPS).join(', ')}`);
	process.exitCode = 1;
}
