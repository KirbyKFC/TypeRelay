// Keep the release page on one line so editor auto-indent cannot alter it.
const fs = require('node:fs');
const { minify } = require('terser');

async function compact(source) {
  const sections = source.trimEnd().split(/<\/?script>/);
  if (sections.length !== 3 || sections[2] !== '') {
    throw Error('Expected one inline script at the end of rx47.html');
  }
  const [html, script] = sections;
  const { code } = await minify(script, {
    ecma: 2020,
    compress: { passes: 3, evaluate: false, inline: false, keep_fargs: false },
    mangle: {
      toplevel: true,
      // Prefer lower case to reduce the number of Shift key presses.
      nth_identifier: { get: i => 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ'[i] ?? '_' + i },
    },
    format: { ascii_only: true, quote_style: 3 },
  });
  const page = html.split(/\r?\n/).map(line => line.trim()).join('') +
    '<script>' + code + '</script>';
  if (/[^ -~]/.test(page)) throw Error('Expected a single line of printable ASCII');
  process.stdout.write(page);
}

compact(fs.readFileSync(process.argv[2], 'utf8'));
