// Regenerates crates/core/fixtures/mockup-format.tsv from ui-mockup.html:
// runs the mockup's own formatting rules over its traffic traces, so the
// Rust formatter (crates/core/src/units.rs) can be compared with them.
//
//   node tools/mockup-format.mjs ui-mockup.html > crates/core/fixtures/mockup-format.tsv

import {readFileSync} from 'node:fs';
const html = readFileSync(process.argv[2], 'utf8');
const script = html.slice(html.indexOf('<script>') + 8, html.indexOf('</script>'));
const start = script.indexOf('/* ───── formatting rules');
const end = script.indexOf('/* ───── state and controls');
const traceStart = script.indexOf('const K=1e3,M=1e6;');
const traceEnd = script.indexOf('const auto={d:autoUnit()');
const code = script.slice(start, end) + script.slice(traceStart, traceEnd) +
  '\nreturn {FAM, num3, autoUnit, fixedUnit, fmtB, TRACE, WTEST};';
const m = new Function(code)();
const lines = [];
for (const fam of ['si', 'iec', 'bit']) {
  for (const [name, trace] of [['trace', m.TRACE], ['wtest', m.WTEST]]) {
    const d = m.autoUnit(), u = m.autoUnit();
    trace.forEach(([rx, tx], i) => {
      const [dn, du] = d(rx, fam), [un, uu] = u(tx, fam);
      lines.push(['auto', fam, name, i, rx, tx, dn, du, un, uu].join('\t'));
    });
  }
  for (const lvl of [0, 1, 2]) for (const bps of [0, 512, 9_994, 9_995, 99_940, 99_950, 999_400, 999_500, 1_234_567, 1_048_576, 123_456_789])
    lines.push(['fixed', fam, lvl, bps, ...m.fixedUnit(bps, fam, lvl)].join('\t'));
}
for (const b of [0, 1, 999, 1000, 1499, 999_400, 999_500, 410e6, 2.26e9, 28.8e9, 4.76e9, 1.92e9, 79.9e9, 1.5e12, 9.999e15])
  lines.push(['total', b, m.fmtB(b)].join('\t'));
for (const v of [0, 0.004, 0.005, 0.125, 1.005, 1.125, 9.994, 9.995, 10, 99.94, 99.95, 100.5, 999.4, 999.49])
  lines.push(['number', v, m.num3(v)].join('\t'));
console.log(lines.join('\n'));
