#!/usr/bin/env node
/**
 * Static checks on the showcase site.
 *
 * These are the mistakes that survive a visual review: a canonical pointing at
 * the wrong host after a domain change, a CSP hash left behind by an edited
 * script, a link to a file that is not deployed.
 *
 *   node site/check.mjs
 */
import { readFileSync, existsSync, readdirSync, statSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

import { headersFor, parseHeaders } from './headers.mjs';

const ROOT = fileURLToPath(new URL('.', import.meta.url));

/**
 * Everything here is checked against `dist/`, which is what Cloudflare serves.
 * Checking the sources would test the intention, and this tests the artefact:
 * the distinction matters for a CSP hash, a fingerprinted stylesheet, or a
 * file that exists in `public/` and never reached the build.
 */
const DIST = join(ROOT, 'dist');
const read = (file) => readFileSync(join(DIST, file), 'utf-8');

/**
 * A path of another deliverable, from the repository root. Only those `SITE_READS` in
 * `scripts/changed-areas.sh` names wake the site job when they change: a file it misses breaks
 * this check on the next pull request that touches the site, not on the one that changed it.
 */
const SITE_READS = (() => {
  const script = readFileSync(join(ROOT, '../scripts/changed-areas.sh'), 'utf-8');
  const reads = /^SITE_READS='([^']+)'$/m.exec(script)?.[1];
  if (reads === undefined) throw new Error('scripts/changed-areas.sh sets no SITE_READS');
  return new RegExp(`^(${reads})`);
})();
const outside = (path) => {
  if (!SITE_READS.test(path)) {
    throw new Error(`site/check.mjs reads ${path}, and SITE_READS in scripts/changed-areas.sh does not wake the site job when it changes`);
  }
  return join(ROOT, '..', path);
};
const readOutside = (path) => readFileSync(outside(path), 'utf-8');

if (!existsSync(DIST)) {
  console.error('site/dist is missing: run `npm run build` in site/ first.');
  process.exit(1);
}

// The one list of languages, read from the source the pages are built from:
// a copy here would miss a language added there.
const { LANGUAGES } = await import('./src/i18n/languages.ts');

/**
 * Where a language's copy of a built file lands, from the language's `path`:
 * English at the root, every other language under its prefix.
 */
const builtAs = (path, file) => `${path.slice(1)}${file}`;


/** A PNG's width and height, which sit in the IHDR right after the signature. */
function pngSize(file) {
  if (!existsSync(file)) return null;
  const buffer = readFileSync(file);
  if (buffer.toString('hex', 0, 8) !== '89504e470d0a1a0a') return null;
  return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20) };
}

const failures = [];
const fail = (message) => failures.push(message);

const index = read('index.html');
const notFound = read('404.html');
const headers = read('_headers');
const pages = { 'index.html': index, '404.html': notFound };
// Read before the origin check, which scans it, and only when it exists: a
// missing file is a failure the llms.txt section names, not a crash here.
const llms = existsSync(join(DIST, 'llms.txt')) ? read('llms.txt') : null;


// -------------------------------------------------------------- one origin
// The canonical, the sitemap, robots.txt and llms.txt state the site's origin.
// A partial rename, one updated and another forgotten, is the failure mode.
const origins = new Set();
const securityTxt = existsSync(join(DIST, '.well-known/security.txt')) ? read('.well-known/security.txt') : '';
if (!securityTxt) fail('.well-known/security.txt is missing from the build');
// Past its date, the file says the contact in it is no longer watched. The
// check fails two months ahead, so a release made in that window renews it
// before a quiet spell lets it lapse, and RFC 9116 asks for less than a year.
const DAY = 24 * 60 * 60 * 1000;
const securityExpires = Date.parse(securityTxt.match(/^Expires:\s*(\S+)/m)?.[1] ?? '');
if (!(securityExpires > Date.now() + 60 * DAY)) {
  fail('.well-known/security.txt expires within 60 days or states no Expires: renew it');
}
if (securityExpires > Date.now() + 366 * DAY) {
  fail('.well-known/security.txt expires more than a year ahead, which RFC 9116 advises against');
}
// Served as RFC 9116 section 3 requires, which the host's default does not.
if (!/^\/\.well-known\/security\.txt\s*\n\s+Content-Type: text\/plain; charset=utf-8$/m.test(headers)) {
  fail('_headers does not serve /.well-known/security.txt as text/plain; charset=utf-8');
}
for (const source of [index, notFound, headers, read('robots.txt'), read('sitemap-index.xml'), llms ?? '', securityTxt]) {
  for (const [, origin] of source.matchAll(/https?:\/\/([a-z0-9.-]+)/gi)) origins.add(origin);
}
// `localhost` and the package repositories appear in the install commands as
// prose, not as hosts the site talks to, and `_headers` names the Web Analytics
// beacon's host. The rest are well-known vocabulary and outbound links.
const EXTERNAL = /(github|schema\.org|gnu\.org|ogp\.me|sitemaps\.org|w3\.org|lucide\.dev|localhost|127\.0\.0\.1|^packages\.routarr\.app$|cloudflareinsights\.com)/;
const own = [...origins].filter((o) => !EXTERNAL.test(o));
if (own.length > 1) fail(`several site origins in use, pick one: ${own.join(', ')}`);
const ORIGIN = own[0];

// ------------------------------------------------------------ translations
// Astro renders the four pages from one set of components, so a translation
// cannot be *stale*: there is no second copy of the page to fall behind.
// What is possible is a catalogue that has drifted from the keys the
// components ask for, so that is what this checks: same keys as English, none
// empty, and a built page at the path the switcher and the sitemap promise.
const catalogue = (code) =>
  JSON.parse(readFileSync(join(ROOT, `src/i18n/${code}.json`), 'utf-8'));

const english = catalogue('en');
/* Every page but the landing, under each language's prefix. */
const SUBPAGES = ['how/index.html', 'api/index.html'];
for (const { code, path } of LANGUAGES) {
  const file = builtAs(path, 'index.html');

  if (!existsSync(join(ROOT, `src/i18n/${code}.json`))) {
    fail(`${code} is in LANGUAGES but has no src/i18n/${code}.json`);
    continue;
  }
  const dictionary = catalogue(code);
  // `JSON.parse` keeps the last of two equal keys without a word, and the other translation is lost.
  const written = [...readFileSync(join(ROOT, `src/i18n/${code}.json`), 'utf-8').matchAll(/^\s*"((?:[^"\\]|\\.)*)"\s*:/gm)]
    .map((m) => m[1]);
  const twice = [...new Set(written.filter((key, at) => written.indexOf(key) !== at))];
  if (twice.length) fail(`src/i18n/${code}.json writes ${twice.slice(0, 3).join(', ')} twice`);

  const missing = Object.keys(english).filter((key) => !(key in dictionary));
  const unknown = Object.keys(dictionary).filter((key) => !(key in english));
  if (missing.length) {
    fail(`src/i18n/${code}.json is missing ${missing.length} key(s): ${missing.slice(0, 3).join(', ')}…`);
  }
  if (unknown.length) {
    fail(`src/i18n/${code}.json has ${unknown.length} key(s) English does not: ${unknown.slice(0, 3).join(', ')}…`);
  }
  for (const [key, value] of Object.entries(dictionary)) {
    if (!String(value).trim()) fail(`src/i18n/${code}.json: ${key} is empty`);
  }

  if (!existsSync(join(DIST, file))) {
    fail(`${file} was not built: run \`npm run build\` in site/`);
    continue;
  }
  pages[file] = read(file);

  /* The other pages are checked exactly as the landing is. Left out, most of
     the site would ship with nothing looking at its links, its labels or the
     English phrases that escape a catalogue. */
  for (const other of SUBPAGES) {
    const built = builtAs(path, other);
    if (!existsSync(join(DIST, built))) {
      fail(`${built} was not built: run \`npm run build\` in site/`);
    } else {
      pages[built] = read(built);
    }
  }

  // The not-found page Cloudflare serves for a miss under this language's
  // prefix, the English one at the root. Astro writes a translated route as a
  // directory, and `astro.config.mjs` moves it to where the lookup finds it.
  const notFoundPage = builtAs(path, '404.html');
  if (!existsSync(join(DIST, notFoundPage))) {
    fail(`${notFoundPage} was not built, so a miss under ${path} is answered in English`);
  } else {
    pages[notFoundPage] = read(notFoundPage);
    if (!pages[notFoundPage].includes(`<html lang="${code}"`)) fail(`${notFoundPage} is not in ${code}`);
  }

  if (!index.includes(`href="${path}" hreflang="${code}"`)) {
    fail(`the built page does not offer ${path} in its language switcher`);
  }
  if (!index.includes(`<link rel="alternate" hreflang="${code}" href="https://${ORIGIN}${path}">`)) {
    fail(`the built page has no hreflang alternate for ${code}`);
  }
}


// ------------------------------------------------ chrome outside the catalogue
// An `aria-label`, a `<b>` in a list, a `//` eyebrow: text written straight into
// a component is invisible to the key parity above and ships in English on the
// three other pages. Every label, alternative text, title and placeholder a
// translated page carries has to differ from the ones of the same page in
// English, and no translated page carries a phrase of `ESCAPED`, English text
// written outside an attribute.
const labelsOf = (html) =>
  new Set([...html.matchAll(/\b(?:aria-label|alt|title|placeholder|data-copied|data-failed(?:-mac)?)="([^"]*)"/g)].map((m) => m[1]));
const englishLabels = Object.fromEntries(
  ['index.html', ...SUBPAGES].map((file) => [file, labelsOf(pages[builtAs('/', file)] ?? '')]),
);
for (const [file, labels] of Object.entries(englishLabels)) {
  if (labels.size < 4) fail(`only ${labels.size} label(s) on the English ${file}: the guard read nothing`);
}
const ESCAPED = ['a few commands','Global dry-run', 'Batch limit', '// before', 'Press Ctrl+C', 'Not affiliated'];
for (const { code, path } of LANGUAGES) {
  if (code === 'en') continue;
  for (const other of ['index.html', ...SUBPAGES]) {
    const file = builtAs(path, other);
    const page = pages[file];
    if (!page) continue;
    for (const label of labelsOf(page)) {
      if (englishLabels[other].has(label)) fail(`${file} announces "${label}" in English`);
    }
    for (const phrase of ESCAPED) {
      if (page.includes(phrase)) fail(`${file} still says "${phrase}" in English`);
    }
  }
}

// ------------------------------------------------------ the sitemap agrees
// The `hreflang` set is declared twice by two different mechanisms: the pages
// write it in their `<head>` from `pathFor`, and the sitemap integration
// writes it from the routes. Google reads both, so they have to say the same
// thing, and nothing but this compares them. A missing `x-default` on one
// side is exactly the kind of drift that shows up months later in Search
// Console and never in a build.
const sitemapIndex = read('sitemap-index.xml');
const sitemapFiles = [...sitemapIndex.matchAll(/<loc>[^<]*\/([^/<]+\.xml)<\/loc>/g)].map((m) => m[1]);
if (!sitemapFiles.length) fail('sitemap-index.xml names no sitemap');

const robotsSitemap = read('robots.txt').match(/^Sitemap:\s*(\S+)/m);
if (!robotsSitemap) {
  fail('robots.txt names no sitemap');
} else if (!robotsSitemap[1].startsWith(`https://${ORIGIN}/`) || !robotsSitemap[1].endsWith('sitemap-index.xml')) {
  fail(`robots.txt points at ${robotsSitemap[1]}, which is not this site's sitemap index`);
} else if (!existsSync(join(DIST, robotsSitemap[1].replace(`https://${ORIGIN}/`, '')))) {
  // The line in robots.txt is written by hand, the index by the generator.
  fail(`robots.txt points at ${robotsSitemap[1]}, which is not built`);
}

const inSitemap = new Set();
let comparedPages = 0;
for (const file of sitemapFiles) {
  const xml = read(file);
  for (const entry of xml.matchAll(/<url>\s*<loc>([^<]+)<\/loc>([\s\S]*?)<\/url>/g)) {
    const [, loc, rest] = entry;
    inSitemap.add(loc);

    const tail = loc.replace(`https://${ORIGIN}/`, '');
    const file = tail === '' ? 'index.html' : `${tail.replace(/\/$/, '')}/index.html`;
    const page = pages[file];
    if (!page) {
      fail(`the sitemap lists ${loc}, which was not built as ${file}`);
      continue;
    }
    comparedPages += 1;

    const fromSitemap = new Set([...rest.matchAll(/hreflang="([^"]+)"/g)].map((m) => m[1]));
    const fromPage = new Set([...page.matchAll(/<link rel="alternate" hreflang="([^"]+)"/g)].map((m) => m[1]));
    const missing = [...fromPage].filter((lang) => !fromSitemap.has(lang));
    const extra = [...fromSitemap].filter((lang) => !fromPage.has(lang));
    if (missing.length) fail(`${file}: the sitemap omits hreflang ${missing.join(', ')}, which the page declares`);
    if (extra.length) fail(`${file}: the sitemap declares hreflang ${extra.join(', ')}, which the page does not`);

    // Exactly one `x-default` per entry: it names the one fallback page.
    const defaults = [...rest.matchAll(/hreflang="x-default" href="([^"]+)"/g)].map((m) => m[1]);
    if (defaults.length !== 1) fail(`${file}: the sitemap declares ${defaults.length} x-default entries, expected one`);
  }
}

// Every built page is offered, and the count is the guard on the guard.
for (const file of Object.keys(pages)) {
  if (file.endsWith('404.html')) continue;
  const path = file === 'index.html' ? '' : file.replace(/index\.html$/, '');
  if (!inSitemap.has(`https://${ORIGIN}/${path}`)) fail(`${file} was built but is not in the sitemap`);
}
if (inSitemap.has(`https://${ORIGIN}/404`) || inSitemap.has(`https://${ORIGIN}/404/`)) {
  fail('the sitemap lists /404, the one page that tells crawlers to go away');
}
if (comparedPages < 12) {
  fail(`compared ${comparedPages} page(s) against the sitemap, so this check is reading almost nothing`);
}

// -------------------------------------------- every page revalidates
// Astro fingerprints what it builds and does not fingerprint the pages, so an
// HTML file cached for any length of time is a page a deploy cannot take back.
// Each built page needs its own rule in `_headers`, so a page added without one
// fails the build instead of going stale quietly. A not-found page is served
// for a miss, at the missing address, where Cloudflare's default answer
// already revalidates: a rule on its own address would reach no visitor.
for (const file of Object.keys(pages)) {
  if (file.endsWith('404.html')) continue;
  const path = file === 'index.html' ? '/' : `/${file.replace(/index\.html$/, '')}`;
  const rule = new RegExp(`^${path.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*\\n\\s+Cache-Control:[^\\n]*must-revalidate`, 'm');
  if (!rule.test(headers)) {
    fail(`_headers has no revalidating Cache-Control for ${path}, so that page can be served stale`);
  }
}

// --------------------------------------------- markup that reached the page
// A catalogue value carrying a tag has to be rendered with `set:html`. Slotted
// as text it is escaped, and the page shows `<em>26 languages.</em>` in full.
// The mistake sits in a single component, and no other check sees it.
for (const [file, page] of Object.entries(pages)) {
  // Attributes included: their quotes are escaped to `&quot;` as well.
  const escaped = page.match(/&lt;\/?(em|strong|b|code|span|br|a|kbd)\b(?:[^&]|&quot;|&#39;|&amp;){0,80}?&gt;/);
  if (escaped) {
    fail(`${file} shows the markup ${escaped[0]} as text: that value needs set:html, or the tag does not belong in the catalogue`);
  }
}

// --------------------------------------------------- the application's words
// A new user looks in the application for the words the site gave them: the
// setting to turn off, the mode it shows, the screen that holds exceptions.
// Another name for one switch sends them looking for a setting nothing shows.
// A term `within` a sentence is a screen or a scope the sentence names.
const TERMS = [
  ['hero.board.mode', 'ModeDryRunShort'],
  ['hero.status.move', 'ActionMove'],
  ['hero.status.correct', 'ActionNone'],
  ['hero.rule.default', 'DefaultCategoryFallback'],
  ['hero.tally', 'Evaluated', 'within'],
  ['hero.tally', 'MovesRequired', 'within'],
  ['hero.tally', 'AlreadyCorrect', 'within'],
  ['safety.b', 'SettingGlobalDryRun'],
  ['faq.p', 'SettingGlobalDryRun', 'within'],
  ['how.p', 'SettingGlobalDryRun', 'within'],
  ['how.foot.2', 'SettingGlobalDryRun', 'within'],
  ['features.name', 'Instances'],
  ['safety.b.2', 'SettingBatchLimit'],
  ['safety.b.3', 'SettingConfirmationThreshold'],
  ['features.name.3', 'Exceptions'],
  ['features.name.6', 'Backups'],
  ['api.step.1', 'Applications', 'within'],
  ['api.step.1', 'ScopeOperate', 'within'],
  ['api.step.1', 'ScopeWrite', 'within'],
  ['api.step.3', 'ApiReference', 'within'],
  ['api.step.3', 'Scope', 'within'],
  ['api.ref.scope', 'Scope', 'within'],
];
for (const { code } of LANGUAGES) {
  const app = JSON.parse(readOutside(`backend/locales/${code}.json`));
  const site = JSON.parse(readFileSync(join(ROOT, `src/i18n/${code}.json`), 'utf-8'));
  for (const [siteKey, appKey, within] of TERMS) {
    const said = (site[siteKey] ?? '').toLowerCase();
    const term = (app[appKey] ?? '').toLowerCase();
    if (!term || (within ? !said.includes(term) : said !== term)) {
      fail(`src/i18n/${code}.json: ${siteKey} reads "${site[siteKey]}", the application says "${app[appKey]}"`);
    }
  }
}
// One form per word, the application's: French leaves "Arr" invariable and
// German makes it masculine.
const FORMS = {
  fr: [[/\bArrs\b/, 'Arr']],
  de: [[/\b(?:das|jedes) (?:\p{L}+e )?Arr\b(?!-)|\bArr, das\b/iu, 'der Arr']],
};
for (const [code, forms] of Object.entries(FORMS)) {
  for (const [key, value] of Object.entries(catalogue(code))) {
    for (const [wrong, right] of forms) {
      const found = String(value).match(wrong)?.[0];
      if (found) fail(`src/i18n/${code}.json: ${key} writes "${found}", the application "${right}"`);
    }
  }
}

// ---------------------------------------------------- facts from the code
// A count the site states is read from the code that makes it true: one more
// condition, a 27th language, a sixth format or a gate moved in the executor
// would otherwise leave the site wrong with every check green. A count is
// written in digits or in words, as its sentence reads best.
{
  const block = (text, opening) => {
    const from = text.indexOf(opening);
    return from < 0 ? '' : text.slice(from, text.indexOf('\n}', from));
  };
  const conditions = (readOutside('backend/src/api/conditions.rs').match(/const CONDITIONS: &\[Spec\] = &\[[\s\S]*?\n *\];/)?.[0]
    .match(/^\s+kind: "/gm) ?? []).length;
  const languages = readdirSync(outside('backend/locales/')).filter((file) => file.endsWith('.json')).length;
  const formats = [...block(readOutside('backend/src/services/notify.rs'), 'pub enum Format {').matchAll(/^\s+([A-Z]\w*),$/gm)].map((m) => m[1]);

  // The executor's gates, in the order it runs them, each with the key of its
  // name on the site. Revalidation runs last, title by title as each move is
  // sent, rather than as a call of its own.
  const GUARDS = {
    guard_dry_run: 'safety.b',
    guard_batch_limit: 'safety.b.2',
    guard_reachable: 'safety.reach',
    guard_capacity: 'safety.capacity',
    guard_confirmation: 'safety.b.3',
  };
  const executed = [...block(readOutside('backend/src/services/executor/mod.rs'), 'pub async fn apply_decisions(')
    .matchAll(/\b(guard_\w+)\(/g)].map((m) => m[1]);
  for (const guard of executed) if (!(guard in GUARDS)) fail(`the executor runs ${guard}, which the safety section does not show`);
  const order = [...executed.map((guard) => GUARDS[guard]), 'safety.b.4'];
  const shown = [...(readFileSync(join(ROOT, 'src/components/sections/Safety.astro'), 'utf-8')
    .match(/const GATES[\s\S]*?\];/)?.[0] ?? '').matchAll(/name: '([^']+)'/g)].map((m) => m[1]);
  if (shown.join() !== order.join()) fail(`the safety section shows the gates as ${shown.join(', ')}, the executor runs ${order.join(', ')}`);
  const gates = order.length;

  // The backups as a new installation takes them, which `features.fact.6` states: on, every
  // 24 hours, and a count kept.
  const settings = readOutside('backend/src/services/settings.rs');
  const shipped = (key) => settings.match(new RegExp(`\\("${key}", Kind::[^"]*"([^"]*)"\\)`))?.[1];
  const kept = Number(shipped('backup_retention_count'));
  if (shipped('backup_enabled') !== 'true' || shipped('backup_interval_hours') !== '24') {
    fail(`features.fact.6 says a backup is taken daily by default, settings.rs ships backup_enabled ${shipped('backup_enabled')} every ${shipped('backup_interval_hours')} hour(s)`);
  }

  if (conditions < 10 || languages < 2 || formats.length < 2 || executed.length < 3 || !(kept > 0)) {
    fail(`read ${conditions} condition(s), ${languages} language(s), ${formats.length} format(s), ${executed.length} guard(s) and ${kept} backup(s) kept from the code: a pattern stopped matching`);
  }

  const WORDS = {
    en: ['', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten'],
    fr: ['', 'un', 'deux', 'trois', 'quatre', 'cinq', 'six', 'sept', 'huit', 'neuf', 'dix'],
    de: ['', 'ein', 'zwei', 'drei', 'vier', 'fünf', 'sechs', 'sieben', 'acht', 'neun', 'zehn'],
    es: ['', 'uno', 'dos', 'tres', 'cuatro', 'cinco', 'seis', 'siete', 'ocho', 'nueve', 'diez'],
  };
  const states = (text, count, code) => {
    const word = WORDS[code]?.[count];
    return new RegExp(`(^|[^\\p{L}\\d])(${count}${word ? `|${word}` : ''})($|[^\\p{L}\\d])`, 'iu').test(text);
  };
  const FACTS = [
    ['rules.h2', conditions, 'conditions'],
    ['features.h2', languages, 'languages'],
    ['explain.p.2', languages, 'languages'],
    ['features.fact.5', formats.length, 'notification formats'],
    ['features.fact.6', kept, 'backups kept'],
    ['header.desc.4', gates, 'gates'],
    ['safety.h2', gates, 'gates'],
    ['safety.p', gates, 'gates'],
  ];
  for (const { code } of LANGUAGES) {
    const said = catalogue(code);
    for (const [key, count, what] of FACTS) {
      if (!states(said[key] ?? '', count, code)) fail(`src/i18n/${code}.json: ${key} does not state the ${count} ${what} the code has`);
    }
  }
  for (const [phrase, count] of [['conditions', conditions], ['languages', languages], ['gates', gates]]) {
    if (!new RegExp(`\\b(${count}|${WORDS.en[count] ?? count}) ${phrase}\\b`, 'i').test(llms ?? '')) {
      fail(`llms.txt does not state the ${count} ${phrase} the code has`);
    }
  }
  for (const format of formats) {
    if (!new RegExp(`\\b${format}\\b`, 'i').test(llms ?? '')) fail(`llms.txt names no ${format} among the notification formats`);
  }
  // The README a visitor reads first states two of the same counts.
  const readme = readOutside('README.md');
  for (const [phrase, count] of [['conditions', conditions], ['languages', languages]]) {
    if (!new RegExp(`\\b${count} ${phrase}\\b`).test(readme)) fail(`README.md does not state the ${count} ${phrase} the code has`);
  }
}

// ------------------------------------------------------- one origin, every page
// The origin above is read off the landing and the files beside it. Every
// other built page names it too, and no other host of the site's own.
for (const [file, page] of Object.entries(pages)) {
  for (const [, origin] of page.matchAll(/https?:\/\/([a-z0-9.-]+)/gi)) {
    if (!EXTERNAL.test(origin) && origin !== ORIGIN) fail(`${file} names ${origin}, while the site is ${ORIGIN}`);
  }
}

// ---------------------------------------------------- written into a component
// Text a reader should get in their language comes from the catalogues. Written
// into a component, it ships in English on the three translated pages. What is
// let through is no language: the name, and a category and a file shown as
// data.
const NOT_LANGUAGE = new Set(['Routarr', 'anime', 'docker-compose.yml']);
let templatesRead = 0;
for (const entry of readdirSync(join(ROOT, 'src'), { recursive: true, withFileTypes: true })) {
  if (!entry.name.endsWith('.astro')) continue;
  templatesRead++;
  const file = join(entry.parentPath ?? entry.path, entry.name);
  let template = readFileSync(file, 'utf-8').replace(/^---[\s\S]*?\n---/, '');
  template = template
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/<(script|style|pre|code|svg)\b[\s\S]*?<\/\1>/g, '');
  let outside = '';
  let depth = 0;
  for (const c of template) {
    if (c === '{') depth++;
    else if (c === '}') depth--;
    else if (depth === 0) outside += c;
  }
  const words = outside
    .replace(/<[^>]*>/g, ' ')
    .replace(/&[a-z]+;/g, ' ')
    .split(/\s+/)
    .filter((word) => /[A-Za-z]{2,}/.test(word) && !NOT_LANGUAGE.has(word));
  if (words.length) fail(`${relative(ROOT, file)} writes text no catalogue translates: ${words.slice(0, 6).join(' ')}`);
}
if (templatesRead < 10) fail(`read ${templatesRead} template(s), so the written-text check is reading almost nothing`);

// ------------------------------------------------------------ first-run command
// The command that prints the generated key is the first-run screen's, which
// the image smoke test runs, restated in the README, llms.txt and the install
// section. A copy that drifts sends a new user to a file that is not there.
const readKey = readOutside('frontend/src/components/ApiKeyGate.svelte')
  .match(/const READ_KEY_COMMAND = '([^']+)'/)?.[1];
if (!readKey) {
  fail('READ_KEY_COMMAND cannot be read out of frontend/src/components/ApiKeyGate.svelte');
} else {
  for (const [file, text] of [
    ['README.md', readOutside('README.md')],
    ['src/llms.txt', llms ?? ''],
    ['src/components/sections/Start.astro', readFileSync(join(ROOT, 'src/components/sections/Start.astro'), 'utf-8')],
  ]) {
    const stated = [...text.matchAll(/docker exec [^\s'"`,]+ cat [^\s'"`,]+/g)].map((m) => m[0]);
    if (!stated.length || stated.some((command) => command !== readKey)) {
      fail(`${file} states the first-run command as ${stated.join(', ') || 'nothing'}, the application as ${readKey}`);
    }
  }
}

// The same for a package, whose command the package smoke test runs.
const packageKey = readOutside('frontend/src/components/ApiKeyGate.svelte')
  .match(/const PACKAGE_KEY_COMMAND = '([^']+)'/)?.[1];
if (!packageKey) {
  fail('PACKAGE_KEY_COMMAND cannot be read out of frontend/src/components/ApiKeyGate.svelte');
} else {
  for (const [file, text] of [
    ['OPERATING.md', readOutside('OPERATING.md')],
    ['src/llms.txt', llms ?? ''],
    ['src/components/sections/Start.astro', readFileSync(join(ROOT, 'src/components/sections/Start.astro'), 'utf-8')],
  ]) {
    const stated = [...text.matchAll(/sudo -u routarr cat [^\s'"`,]+/g)].map((m) => m[0]);
    if (!stated.length || stated.some((command) => command !== packageKey)) {
      fail(`${file} states the package's key command as ${stated.join(', ') || 'nothing'}, the application as ${packageKey}`);
    }
  }
}

// The same for the Windows installer, whose command its smoke test runs. The
// Svelte source escapes each backslash, Start.astro writes it raw.
const windowsKey = readOutside('frontend/src/components/ApiKeyGate.svelte')
  .match(/const WINDOWS_KEY_COMMAND = '([^']+)'/)?.[1]
  ?.replaceAll('\\\\', '\\');
if (!windowsKey) {
  fail('WINDOWS_KEY_COMMAND cannot be read out of frontend/src/components/ApiKeyGate.svelte');
} else {
  for (const [file, text] of [
    ['OPERATING.md', readOutside('OPERATING.md')],
    ['src/llms.txt', llms ?? ''],
    ['src/components/sections/Start.astro', readFileSync(join(ROOT, 'src/components/sections/Start.astro'), 'utf-8')],
  ]) {
    const stated = [...text.matchAll(/Get-Content \$env:[^\s'"`,]+/g)].map((m) => m[0]);
    if (!stated.length || stated.some((command) => command !== windowsKey)) {
      fail(`${file} states the Windows key command as ${stated.join(', ') || 'nothing'}, the application as ${windowsKey}`);
    }
  }
}

// The compose file the install section offers is the README's, key for key:
// whichever a reader copies, the container is hardened the same way.
{
  const readme = readOutside('README.md').match(/^```yaml\n(services:\n[\s\S]*?)^```/m)?.[1];
  if (!readme) fail('README.md holds no compose file opening on services:');
  for (const { path } of LANGUAGES) {
    const file = builtAs(path, 'index.html');
    const offered = (pages[file] ?? '').match(/<span class="name">docker-compose\.yml<\/span>[\s\S]*?<code>([\s\S]*?)<\/code>/)?.[1]
      ?.split(/<[^>]*>/).join('').replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, '&');
    if (!offered) {
      fail(`${file} offers no docker-compose.yml`);
    } else if (readme && offered.trimEnd() !== readme.trimEnd()) {
      const [ours, theirs] = [offered, readme].map((text) => text.trimEnd().split('\n'));
      const at = ours.findIndex((line, i) => line !== theirs[i]);
      const line = at < 0 ? ours.length : at;
      fail(`${file}: the compose file reads "${ours[line] ?? '(its end)'}" on line ${line + 1}, the README's "${theirs[line] ?? '(its end)'}"`);
    }
  }
}

// ------------------------------------------------------- keys nobody asks for
// A catalogue grows by addition and never by subtraction unless something
// looks: a key that outlives the section using it is four strings a translator
// is asked to keep. A key is referenced literally by a component, or by a
// `data-key` of the link preview card (`og.html`).
{
  const sources = readdirSync(join(ROOT, 'src'), { recursive: true, withFileTypes: true })
    .filter((e) => e.isFile() && /\.(astro|ts)$/.test(e.name))
    .map((e) => readFileSync(join(e.parentPath ?? e.path, e.name), 'utf-8'))
    .concat(readFileSync(join(ROOT, 'og.html'), 'utf-8'))
    .join('\n');
  // The reference builds its keys from the contract's own names
  // (`src/contract.ts`), so they are read here from this checkout's contract:
  // each operation and group of it has a sentence, and a key naming none is
  // left behind. A release's contract is part of this one, since an
  // operation is never removed.
  const contract = JSON.parse(readOutside('backend/openapi/v1.json'));
  // An old path still answered is listed apart, under `#deprecated`, with no
  // sentence of its own.
  const current = Object.values(contract.paths).flatMap((methods) =>
    Object.values(methods).filter((operation) => !operation.deprecated),
  );
  const operations = current.map((operation) => operation.operationId);
  const deprecated = Object.values(contract.paths).flatMap((methods) =>
    Object.values(methods).filter((operation) => operation.deprecated),
  );
  const built = new Set([
    ...operations.map((id) => `api.ref.op.${id}`),
    ...(contract.tags ?? []).flatMap(({ name }) => [`api.ref.tag.${name}`, `api.ref.tag.${name}.note`]),
    ...['path', 'query', 'header'].map((where) => `api.ref.in.${where}`),
  ]);
  for (const key of built) {
    if (!(key in english)) fail(`src/i18n/en.json has no ${key}, which the API reference builds from the contract`);
  }
  // The English sentence of an operation is the contract's own summary, which
  // the application's reference screen shows: two wordings for one operation
  // would drift.
  for (const { operationId, summary } of current) {
    const said = english[`api.ref.op.${operationId}`];
    if (said !== undefined && said !== summary) {
      fail(`src/i18n/en.json: api.ref.op.${operationId} reads "${said}", the contract "${summary}"`);
    }
  }

  // Each entry of the reference is linkable: an operation by its
  // `operationId`, a type by `schema-` and its name, each once per page, and
  // every operation shows the full path a client calls.
  const anchors = new Set([
    ...operations,
    ...Object.keys(contract.components?.schemas ?? {}).map((name) => `schema-${name}`),
  ]);
  const server = contract.servers?.[0]?.url ?? '';
  for (const { path } of LANGUAGES) {
    const file = builtAs(path, 'api/index.html');
    const page = pages[file] ?? '';
    const ids = [...page.matchAll(/<details class="ref-op"[^>]*\bid="([^"]+)"/g)].map((m) => m[1]);
    const entries = (page.match(/<details class="ref-op"/g) ?? []).length;
    if (!entries || ids.length !== entries) fail(`${file}: ${entries - ids.length} of ${entries} reference entries carry no id`);
    if (new Set(ids).size !== ids.length) fail(`${file}: two reference entries share an id`);
    for (const id of ids) if (!anchors.has(id)) fail(`${file}: the reference entry #${id} names no operation or type`);
    // The page says it lists every operation, and one filed under a tag the
    // contract does not declare would drop out of it without a word.
    const shownOperations = new Set(ids.filter((id) => !id.startsWith('schema-')));
    for (const id of operations) if (!shownOperations.has(id)) fail(`${file}: the reference leaves out the operation ${id}`);
    // The `Link` header of every answer to an old path names this section, and
    // an installation of an earlier release sends its callers there.
    const section = page.match(/<div class="ref-group" id="deprecated">([\s\S]*?)(?=<div class="ref-group"|<\/section>)/)?.[1];
    if (section === undefined) fail(`${file}: no #deprecated section, which the Link header of an old path names`);
    const pairs = (section?.match(/<dt>/g) ?? []).length;
    if (pairs !== deprecated.length) fail(`${file}: #deprecated lists ${pairs} old paths, the contract ${deprecated.length}`);
    for (const [, shown] of page.matchAll(/<span class="ref-method[^"]*">[A-Z]+<\/span><code class="ref-path">([^<]+)</g)) {
      if (!shown.startsWith(`${server}/`)) fail(`${file}: the operation ${shown} is shown without ${server}`);
    }
  }
  // On a desktop every path keeps one line, so the path column is a character
  // wider than the longest one, read from the stylesheet's widest `.ref-path`.
  const longest = Object.entries(contract.paths)
    .filter(([, methods]) => Object.values(methods).some((operation) => !operation.deprecated))
    .map(([path]) => `${server}${path}`)
    .reduce((a, b) => (b.length > a.length ? b : a), '');
  const column = Math.max(...[...readFileSync(join(ROOT, 'src/styles/site.css'), 'utf-8')
    .matchAll(/\.ref-path \{[^}]*\bwidth: (\d+)ch/g)].map((m) => Number(m[1])));
  if (!(column > longest.length)) {
    fail(`site.css gives .ref-path ${column}ch, and ${longest} takes ${longest.length}: it breaks onto a second line`);
  }
  const unused = Object.keys(english).filter((key) => {
    if (built.has(key)) return false;
    return !sources.includes(`'${key}'`) && !sources.includes(`"${key}"`);
  });
  if (unused.length) {
    fail(`src/i18n/en.json has ${unused.length} key(s) no component references: ${unused.slice(0, 4).join(', ')}${unused.length > 4 ? '…' : ''}`);
  }
}

// ------------------------------------------------------------ French spacing
// French puts a space before `?`, `!`, `:`, `;`, `»` and `%` and after `«`. A
// plain one lets the mark wrap alone onto the next line on a phone.
for (const [key, value] of Object.entries(catalogue('fr'))) {
  const loose = String(value).match(/\S ([?!:;»%])|« /);
  if (loose) fail(`src/i18n/fr.json: ${key} breaks before or after "${loose[0].trim()}", use a no-break space`);
}

// ------------------------------------------------- entities in a catalogue
// A catalogue value is a string, not markup. An `&amp;` written there is
// double-escaped the moment it goes through a template that escapes, and the
// page then shows the entity itself: `amd64 &amp; arm64` renders as written.
for (const { code } of LANGUAGES) {
  const dictionary = catalogue(code);
  for (const [key, value] of Object.entries(dictionary)) {
    const entity = String(value).match(/&(amp|lt|gt|quot|#\d+);/);
    if (entity && !/<[a-z]/i.test(String(value))) {
      fail(`src/i18n/${code}.json: ${key} carries the entity ${entity[0]} in a value that is not markup`);
    }
  }
}

// ---------------------------------------------------------- words in CSS
// A word a stylesheet prints through `content` never reaches a catalogue, so it
// reads in English on all four pages. The check above cannot see it, since the
// key it would need does not exist. Symbols are fine there, letters are not.
// CSS escapes are removed first: `\2212` is a minus sign, not text. A symbol
// is read aloud too, unless an alternative follows a slash: decoration takes
// an empty one.
const stylesheets = readdirSync(join(DIST, '_astro')).filter((file) => file.endsWith('.css'));
let printed = 0;
for (const sheet of stylesheets) {
  for (const [, , value, rest] of read(`_astro/${sheet}`).matchAll(/content:\s*(["'])((?:\\.|(?!\1).)*)\1([^;}]*)/g)) {
    printed += 1;
    if (/\p{L}/u.test(value.replace(/\\[0-9a-fA-F]{1,6}\s?/g, ''))) {
      fail(`_astro/${sheet} prints "${value}" through CSS content, which no translation reaches`);
    }
    if (value.trim() && !/^\s*\//.test(rest)) {
      fail(`_astro/${sheet} prints "${value}" through CSS content with no alternative after a slash, so it is read aloud`);
    }
  }
}
// The count is the guard on the guard: a pattern that stops matching minified
// output would pass having read nothing.
if (!stylesheets.length || printed < 3) {
  fail(`read ${printed} CSS content string(s) in ${stylesheets.length} stylesheet(s): the check is reading nothing`);
}

// ----------------------------------------------------------- version
// The page states which version it describes, anywhere a visitor reads it: the
// one `backend/Cargo.toml` declares, and the JSON-LD says the same. Production
// is built at a release's tag, which `site.yml` names in
// `ROUTARR_SITE_RELEASE`: a checkout whose crate names another version would
// deploy a page describing a version nobody can pull.
const cargo = readOutside('backend/Cargo.toml');
const version = cargo.match(/^version = "([^"]+)"/m)?.[1];
if (!version) fail('could not read the version from Cargo.toml');
else {
  if (!index.includes(`"softwareVersion": "${version}"`)) {
    fail(`index.html: softwareVersion is not ${version}, the version backend/Cargo.toml declares`);
  }
  if (!index.includes(`v${version}`)) {
    fail(`index.html: the page states no version, and backend/Cargo.toml declares ${version}`);
  }
  const release = process.env.ROUTARR_SITE_RELEASE;
  if (release !== undefined && release !== `v${version}`) {
    fail(`the build is for the release ${release || '(none named)'}, and this checkout declares ${version}`);
  }

  // A document the site links describes the release the page names, so it is
  // read at that release's tag. The security policy is the one in force.
  let documents = 0;
  for (const [file, text] of [...Object.entries(pages), ['llms.txt', llms ?? '']]) {
    const linked = /(?:github\.com\/Routarr\/Routarr\/(?:blob|tree|raw)|raw\.githubusercontent\.com\/Routarr\/Routarr)\/([^/\s"')]+)\/([^\s"')#]+)/g;
    for (const [, ref, document] of text.matchAll(linked)) {
      documents += 1;
      const at = document === 'SECURITY.md' ? 'main' : `v${version}`;
      if (ref !== at) fail(`${file} links ${document} at ${ref}, not at ${at}`);
    }
  }
  const footers = Object.keys(pages).filter((file) => !file.endsWith('404.html')).length;
  if (documents < footers) fail(`read ${documents} link(s) to a document of the repository, fewer than the ${footers} footers hold`);
}

// ------------------------------------------------------- language offer
// The banner is filled in by site.js from the switcher links, so the two have
// to agree: an id renamed on one side and not the other leaves a reader who
// asked for French looking at English, and nothing anywhere would say so.
const siteScript = read('assets/site.js');
for (const { code } of LANGUAGES) {
  // Matched on the tag rather than on adjacent attributes: attribute order is
  // not meaningful in HTML, and a check that depends on it fails for a reason
  // that has nothing to do with what it is guarding.
  const tag = index.match(new RegExp(`<a [^>]*hreflang="${code}"[^>]*>`))?.[0] ?? '';
  if (!tag) fail(`index.html: no switcher link for ${code}`);
  else {
    if (!tag.includes('data-offer="')) {
      fail(`index.html: the ${code} switcher link carries no data-offer for the banner to read`);
    }
    if (!tag.includes('data-dismiss="')) {
      fail(`index.html: the ${code} switcher link carries no data-dismiss for the banner's close button`);
    }
  }
}
if (!index.includes('id="lang-hint"')) fail('index.html: #lang-hint is missing: site.js builds the banner into it');
if (!siteScript.includes('lang-hint')) fail('assets/site.js never mentions #lang-hint');
if (!/<div class="lang-hint" id="lang-hint"[^>]*\bhidden[^>]*>/.test(index)) {
  fail('index.html: the language banner must start hidden, or a reader without JavaScript sees an empty strip');
}

// -------------------------------------------------------------- csp hash
const inline = [...index.matchAll(/<script>([\s\S]*?)<\/script>/gi)].map((m) => m[1]);
if (inline.length !== 1) fail(`expected exactly one inline <script> in index.html, found ${inline.length}`);
for (const script of inline) {
  const digest = `sha256-${createHash('sha256').update(script).digest('base64')}`;
  if (!headers.includes(digest)) {
    fail(`the inline script's hash is not in _headers: the page would render unstyled and dead.\n    expected: ${digest}`);
  }
}
// Every page, and every inline script whatever its `type`: a component's
// `<script>` short enough for Astro to inline arrives as `type="module"`, and
// the CSP blocks it without a word. Structured data is not a script.
for (const [file, page] of Object.entries(pages)) {
  for (const [, script] of page.matchAll(/<script(?![^>]*\bsrc=)(?![^>]*application\/ld\+json)[^>]*>([\s\S]*?)<\/script>/gi)) {
    if (!headers.includes(`sha256-${createHash('sha256').update(script).digest('base64')}`)) {
      fail(`${file} carries an inline script whose hash is not in _headers, so the CSP blocks it`);
    }
  }
}

// -------------------------------------------------------------- head tags
for (const [name, source] of Object.entries(pages)) {
  const title = source.match(/<title>([^<]*)<\/title>/)?.[1] ?? '';
  if (title.length < 15 || title.length > 65) fail(`${name}: title is ${title.length} chars, aim for 15-65`);

  const description = source.match(/<meta name="description" content="([^"]*)"/)?.[1] ?? '';
  if (description.length < 70 || description.length > 165) {
    fail(`${name}: meta description is ${description.length} chars, aim for 70-165`);
  }

  const h1 = [...source.matchAll(/<h1[\s>]/g)].length;
  if (h1 !== 1) fail(`${name}: ${h1} <h1> elements, there must be exactly one`);

  if (!/<html lang="[a-z-]+"/.test(source)) fail(`${name}: <html> has no lang attribute`);
  // `style-src 'self'` blocks every inline style, silently: the page renders
  // without it and only the browser console says so.
  const inlineStyles = [...source.matchAll(/<[a-z][^>]*\sstyle="/g)].length + [...source.matchAll(/<style[\s>]/g)].length;
  if (inlineStyles) fail(`${name}: ${inlineStyles} inline style(s) the CSP will block`);
  if (!source.includes('name="viewport"')) fail(`${name}: no viewport meta`);
}

if (!index.includes(`<link rel="canonical" href="https://${ORIGIN}/">`)) fail('index.html: canonical missing or not the site origin');
if (!index.includes('application/ld+json')) fail('index.html: no structured data');
try {
  JSON.parse(index.match(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/)[1]);
} catch (error) {
  fail(`index.html: the JSON-LD block is not valid JSON (${error.message})`);
}
// The structured data is one graph: the site, the page and the software. The
// page states its language and describes itself in its own words, since an
// English sentence declared French is what a search engine shows a French
// reader. The software reads the same on every page of a language, or a
// search engine meets one application per page.
const softwareDescriptions = {};
for (const [file, source] of Object.entries(pages)) {
  const block = source.match(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/)?.[1];
  if (!block) continue;
  const graph = JSON.parse(block)['@graph'] ?? [];
  const node = (type) => graph.filter((entity) => entity['@type'] === type);
  const lang = source.match(/<html lang="([a-z]+)"/)?.[1];
  const meta = source.match(/<meta name="description" content="([^"]*)"/)?.[1]
    ?.replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&amp;/g, '&');
  const [site, webPage, software] = [node('WebSite'), node('WebPage'), node('SoftwareApplication')];
  if (site.length !== 1 || site[0].name !== 'Routarr' || site[0].url !== `https://${ORIGIN}/`) {
    fail(`${file}: the structured data names no single WebSite "Routarr" at https://${ORIGIN}/`);
  }
  if (webPage.length !== 1) {
    fail(`${file}: the structured data holds ${webPage.length} WebPage(s), expected one`);
  } else {
    if (webPage[0].inLanguage !== lang) fail(`${file}: the structured data says ${webPage[0].inLanguage}, the page ${lang}`);
    if (webPage[0].description !== meta) fail(`${file}: the structured data describes the page in other words than its own description`);
  }
  if (software.length !== 1) {
    fail(`${file}: the structured data holds ${software.length} SoftwareApplication(s), expected one`);
  } else {
    const said = (softwareDescriptions[lang] ??= software[0].description);
    if (software[0].description !== said) fail(`${file}: the software is described otherwise than on the other ${lang} pages`);
  }
}

// -------------------------------------------------------------- links
let linksChecked = 0;
for (const [name, source] of Object.entries(pages)) {
  const ids = new Set([...source.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
  for (const [, href] of source.matchAll(/href="([^"]+)"/g)) {
    linksChecked += 1;
    if (href.startsWith('#')) {
      if (!ids.has(href.slice(1))) fail(`${name}: in-page link ${href} points at no element`);
    } else if (href.startsWith('/')) {
      const [target, fragment] = href.split('#');
      const file = target.endsWith('/') ? `${target}index.html` : target;
      if (!existsSync(join(DIST, file.slice(1)))) {
        fail(`${name}: link ${href} has no file behind it`);
      } else if (fragment !== undefined && !(pages[file.slice(1)] ?? read(file.slice(1))).includes(`id="${fragment}"`)) {
        fail(`${name}: link ${href} points at no element of ${file}`);
      }
    }
  }
}

// The landing's last card names six subjects of the detail page. Six links to
// its top would name places the reader is never taken to.
for (const [name, source] of Object.entries(pages)) {
  const list = source.match(/<ul class="more-list">([\s\S]*?)<\/ul>/)?.[1];
  if (!list) continue;
  const targets = [...list.matchAll(/href="([^"]+)"/g)].map((m) => m[1]);
  if (new Set(targets).size !== targets.length) fail(`${name}: the subjects of the "More" card share a destination`);
}

if (linksChecked < 20) fail(`only ${linksChecked} href examined across the pages: the check read nothing`);

// -------------------------------------------------------------- no third party
// The site must *fetch* nothing from outside: it is the cheapest privacy
// guarantee and it is what keeps the CSP at `default-src 'none'`. Outbound
// <a href> links are navigation, not a request the visitor's browser makes.
// HTML takes a tag or an attribute in any case and a value in either quote or
// none, and `srcset` names several URLs: each form is read, or one slips by.
const attribute = (tag, name) => {
  const m = tag.match(new RegExp(`\\s${name}=(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i'));
  return m ? (m[1] ?? m[2] ?? m[3]) : undefined;
};
for (const [name, source] of Object.entries(pages)) {
  for (const [tag, element] of source.matchAll(/<(link|script|img|source|iframe|video|audio)\b[^>]*>/gi)) {
    // A <link rel="canonical"> names a URL, it does not fetch one.
    const rel = attribute(tag, 'rel') ?? '';
    if (element.toLowerCase() === 'link' && !/^(stylesheet|preload|prefetch|icon|apple-touch-icon|manifest|preconnect|dns-prefetch)$/i.test(rel)) {
      continue;
    }
    const urls = ['src', 'href'].map((a) => attribute(tag, a));
    for (const candidate of (attribute(tag, 'srcset') ?? '').split(',')) urls.push(candidate.trim().split(/\s+/)[0]);
    const url = urls.find((u) => /^(?:https?:)?\/\//i.test(u ?? ''));
    if (url) fail(`${name}: loads a third-party subresource: ${url}`);
  }
}

// -------------------------------------------------------------- llms.txt
// Written by hand, so a link in it can name a page the build never produced.
// The convention (llmstxt.org) fixes how it opens: an H1 naming the project,
// then a blockquote summing it up. A page is linked by its trailing slash,
// since the bare directory answers with a redirect.
if (llms === null) {
  fail('dist/llms.txt is missing: src/pages/llms.txt.ts writes it from src/llms.txt');
} else {
  const [first = '', second = ''] = llms.split('\n').filter((line) => line.trim());
  if (!first.startsWith('# ')) fail(`llms.txt opens with "${first}" instead of an H1 naming the project`);
  if (!second.startsWith('> ')) fail(`llms.txt follows its first line with "${second}" instead of a blockquote summary`);

  let linked = 0;
  for (const [written] of llms.matchAll(/https?:\/\/[^\s()<>[\]"'`]+/g)) {
    const address = written.replace(/[.,:!?]+$/, '');
    const url = new URL(address);
    if (url.hostname !== ORIGIN) continue;
    linked += 1;
    const file = url.pathname.endsWith('/') ? `${url.pathname}index.html` : url.pathname;
    const entry = statSync(join(DIST, file), { throwIfNoEntry: false });
    if (entry?.isDirectory()) {
      fail(`llms.txt links to ${address}, a directory that answers with a redirect: end the path with a slash`);
    } else if (!entry?.isFile()) {
      fail(`llms.txt links to ${address}, and nothing is built at dist${file}`);
    }
  }
  // The count is the guard on the guard: a pattern that stops matching the
  // links passes having checked none.
  if (!linked) fail(`llms.txt links to no page on ${ORIGIN}, so the link check read nothing`);
}

// A text file the host types with no charset is read as Latin-1, so every
// accented letter of a copy reaches a client garbled.
const RULES = parseHeaders(headers);
const typedAs = (path, type) => {
  const stated = headersFor(RULES, path)['Content-Type'];
  if (stated !== type) fail(`_headers serves ${path} as ${stated ?? 'the host types it'}, not ${type}`);
};
typedAs('/llms.txt', 'text/plain; charset=utf-8');

// ------------------------------------------------- copies for language models
// Every page has its Markdown copy beside it (`markdown.mjs`), which llms.txt
// links: its one top heading is the page's, no tag of the page is left in, and
// every term the page lists is there.
let copies = 0;
const plain = (html) => html.split(/<[^>]*>/).join('').replace(/&#39;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, '<')
  .replace(/&gt;/g, '>').replace(/&amp;/g, '&').replace(/\s+/g, ' ').trim();
for (const [file, page] of Object.entries(pages)) {
  if (file.endsWith('404.html')) continue;
  typedAs(`/${file}.md`, 'text/markdown; charset=utf-8');
  const copy = existsSync(join(DIST, `${file}.md`)) ? read(`${file}.md`) : '';
  const unmarked = copy.replace(/`/g, '');
  for (const [, term] of page.matchAll(/<dt\b[^>]*>([\s\S]*?)<\/dt>/g)) {
    if (copy && !unmarked.includes(`**${plain(term)}**`)) fail(`${file}.md leaves out "${plain(term)}", which the page lists`);
  }
  const heading = plain(page.match(/<h1[^>]*>([\s\S]*?)<\/h1>/)?.[1] ?? '');
  const top = copy.match(/^# (.+)$/gm) ?? [];
  if (!copy) fail(`${file} has no Markdown copy at ${file}.md`);
  else if (top.length !== 1 || top[0].replace(/[*_]/g, '').slice(2).trim() !== heading) {
    fail(`${file}.md opens on ${top.join(' / ') || 'no top heading'}, the page on "${heading}"`);
  } else if (/<\/?(?:div|span|section|p|a|li|ul|td|tr|details|summary)\b/.test(copy.replace(/```[\s\S]*?```/g, ''))) {
    fail(`${file}.md keeps markup of the page`);
  }
  copies += 1;
}
if (copies < 12) fail(`read ${copies} Markdown copies, expected one per page`);

// ------------------------------------------------------------- og:locale
// A link preview states the page's language, and each translation names the
// others. A page that omits `og:locale` is taken for `en_US`, whatever its
// language.
for (const { code, path } of LANGUAGES) {
  const file = builtAs(path, 'index.html');
  const page = pages[file];
  if (!page) continue;
  const stated = page.match(/property="og:locale" content="([a-z]{2}_[A-Z]{2})"/)?.[1];
  if (!stated?.startsWith(`${code}_`)) fail(`${file}: og:locale is ${stated ?? 'missing'}`);
  const others = (page.match(/property="og:locale:alternate"/g) ?? []).length;
  if (others !== LANGUAGES.length - 1) {
    fail(`${file}: ${others} og:locale:alternate, expected ${LANGUAGES.length - 1}`);
  }
}

// -------------------------------------------------------------- icons
// The SVG favicon is the source of truth, but it is not enough on its own:
// older Safari ignores `type="image/svg+xml"`, and crawlers and unfurlers ask
// the origin root for /favicon.ico without reading the document at all. All
// three are rendered from the SVG by `node site/icons.mjs`. This fails when one
// is missing or is not the format it claims, but it cannot see a copy older
// than the drawing: an edit to the SVG reruns the script.
for (const file of ['assets/favicon-32.png', 'assets/apple-touch-icon.png']) {
  if (!existsSync(join(DIST, file))) fail(`${file} is missing: run node site/icons.mjs`);
  else if (!pngSize(join(DIST, file))) fail(`${file} is not a PNG`);
}

// iOS asks for 180x180 and does not read a `sizes` attribute, so that one is a
// constant rather than something the page declares.
const apple = pngSize(join(DIST, 'assets/apple-touch-icon.png'));
if (apple && (apple.width !== 180 || apple.height !== 180)) {
  fail(`assets/apple-touch-icon.png is ${apple.width}x${apple.height}, iOS asks for 180x180`);
}

// A `sizes` attribute is a promise to the browser, which picks an icon by it
// without ever opening the file. Compare it against the real pixels: announcing
// 32x32 over a 48x48 image is exactly the kind of mistake no visual review sees.
let iconSizesChecked = 0;
for (const [name, source] of Object.entries(pages)) {
  for (const [tag] of source.matchAll(/<link\b[^>]*\brel="(?:icon|apple-touch-icon)"[^>]*>/g)) {
    const href = tag.match(/\bhref="([^"]+)"/)?.[1];
    const declared = tag.match(/\bsizes="(\d+)x(\d+)"/);
    if (!href || !declared) continue;
    // Under `dist`, where the built page's paths resolve. Read from the
    // repository root instead, no icon exists and nothing is ever compared.
    const size = pngSize(join(DIST, href.slice(1)));
    if (!size) {
      fail(`${name}: ${href} announces a size but is not a PNG that can be measured`);
      continue;
    }
    iconSizesChecked += 1;
    if (size.width !== Number(declared[1]) || size.height !== Number(declared[2])) {
      fail(`${name}: ${href} is announced ${declared[1]}x${declared[2]} but is ${size.width}x${size.height}`);
    }
  }
}
if (iconSizesChecked < Object.keys(pages).length) {
  fail(`only ${iconSizesChecked} icon size(s) measured across ${Object.keys(pages).length} pages`);
}

// The card a link preview renders, one per language: each page names its own
// and announces 1200x630, and a mismatched image is cropped or refused by the
// network that reads it.
for (const { code, path } of LANGUAGES) {
  for (const file of ['index.html', ...SUBPAGES]) {
    const page = pages[builtAs(path, file)];
    if (!page) continue;
    const card = page.match(/property="og:image" content="https:\/\/[^/"]+(\/[^"]+)"/)?.[1];
    if (card !== `/assets/og-${code}.png`) {
      fail(`${builtAs(path, file)}: og:image is ${card ?? 'missing'}, not the ${code} card`);
      continue;
    }
    const size = pngSize(join(DIST, card.slice(1)));
    const declared = page.match(/property="og:image:width" content="(\d+)"[\s\S]*?property="og:image:height" content="(\d+)"/);
    if (!size) fail(`${card} is missing or not a PNG: run node site/og.mjs`);
    else if (!declared) fail(`${builtAs(path, file)} declares no og:image size`);
    else if (size.width !== Number(declared[1]) || size.height !== Number(declared[2])) {
      fail(`${card} is ${size.width}x${size.height}, the page declares ${declared[1]}x${declared[2]}`);
    }
  }
}

if (!existsSync(join(DIST, 'favicon.ico'))) {
  fail('favicon.ico is missing from the site root: run node site/icons.mjs');
} else {
  const ico = readFileSync(join(DIST, 'favicon.ico'));
  // Reserved word, type 1 (icon), at least one image.
  if (ico.readUInt16LE(0) !== 0 || ico.readUInt16LE(2) !== 1 || ico.readUInt16LE(4) < 1) {
    fail('favicon.ico is not a valid icon file');
  }
}

for (const [name, source] of Object.entries(pages)) {
  for (const reference of ['/assets/favicon.svg', '/assets/favicon-32.png', '/assets/apple-touch-icon.png']) {
    if (!source.includes(reference)) fail(`${name}: does not reference ${reference}`);
  }
}


// -------------------------------------------------------------- theme parity
// Read from the source rather than from `dist/`: Astro fingerprints the built
// stylesheet, so its name changes with its bytes and there is nothing stable
// to open, and the palettes are a property of what was written.
const css = readFileSync(join(ROOT, 'src/styles/site.css'), 'utf-8');
function tokensOf(pattern) {
  const block = css.match(pattern)?.[1] ?? '';
  return Object.fromEntries([...block.matchAll(/(--[a-z-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
}
// Every page opens dark, and light is reached only by stamping
// `data-theme="light"`. A `prefers-color-scheme` block that redefined the
// palette would hand that choice to the visitor's system, which is the one
// decision here that must not be undone by accident.
if (/@media\s*\(prefers-color-scheme[^)]*\)\s*\{[^{]*\{[^}]*--bg:/.test(css)) {
  fail('site.css redefines the palette under prefers-color-scheme: every page opens dark, and light is a stamped choice');
}
const dark = tokensOf(/:root\[data-theme="dark"\]\s*\{([\s\S]*?)\}/);
if (Object.keys(dark).length < 10) {
  fail(`the dark palette reads ${Object.keys(dark).length} token(s), so this check is reading nothing`);
}
// A colour the light palette sets and the dark one leaves alone shows its light
// value on a dark page, which the contrast pairs below may never measure.
const lightPalette = tokensOf(/^:root\s*\{([\s\S]*?)\}/m);
const colours = (palette) =>
  Object.keys(palette).filter((token) => /^(#|rgb|hsl|oklch|color-mix)/.test(palette[token]));
for (const token of colours(lightPalette)) {
  if (!(token in dark)) fail(`site.css: the dark palette leaves ${token} at its light value`);
}
for (const token of colours(dark)) {
  if (!(token in lightPalette)) fail(`site.css: the dark palette sets ${token}, which the light one never defines`);
}

// -------------------------------------------------------------- tokens that exist
// A `var()` naming a token defined nowhere makes its declaration invalid, which
// the browser drops without a word: a hover that changes nothing.
const definedTokens = new Set([...css.matchAll(/(--[a-z0-9-]+)\s*:/g)].map((m) => m[1]));
const undefinedTokens = [...new Set([...css.matchAll(/var\(\s*(--[a-z0-9-]+)/g)].map((m) => m[1]))]
  .filter((token) => !definedTokens.has(token));
if (undefinedTokens.length) fail(`site.css reads tokens it never defines: ${undefinedTokens.join(', ')}`);

// -------------------------------------------------------------- contrast
// WCAG 2.1 AA for normal text is 4.5:1. Measured rather than eyeballed: an
// accent just under the floor looks perfectly fine.
function luminance(hex) {
  const channels = [1, 3, 5].map((i) => parseInt(hex.substr(i, 2), 16) / 255);
  const linear = channels.map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
}
function contrast(a, b) {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}
// The bare `:root` block is the light palette, `dark` the one every page opens in.
const light = tokensOf(/^:root\s*\{([\s\S]*?)\}/m);
// `--accent` is decorative only (borders, glows) and is exempt. The tokens that
// carry text are `--accent-text` (amber as text) and `--accent-ink` over both
// button fills: the primary button's rest and hover states are two flat
// colours, and either can be the worst case. `--focus` carries a state rather
// than text (the ring says where the keyboard is), and WCAG 1.4.11 asks 3:1 of
// it against everything it can land on.
const TEXT_PAIRS = [['--text', '--bg'], ['--text-soft', '--bg'], ['--text-muted', '--bg'], ['--text-muted', '--bg-card'], ['--accent-text', '--bg'], ['--accent-text', '--bg-card'], ['--accent-ink', '--accent-fill'], ['--accent-ink', '--accent-fill-hi']];
const STATE_PAIRS = [['--focus', '--bg', 3], ['--focus', '--bg-card', 3]];
for (const [label, palette] of [['light', light], ['dark', dark]]) {
  for (const [fg, bg, floor = 4.5] of [...TEXT_PAIRS, ...STATE_PAIRS]) {
    const a = palette[fg];
    const b = palette[bg];
    // A pair that cannot be measured is a token missing from the palette, not
    // a pass.
    if (!/^#[0-9a-f]{6}$/i.test(a ?? '') || !/^#[0-9a-f]{6}$/i.test(b ?? '')) {
      fail(`${label} theme: ${fg} on ${bg} cannot be measured (${a ?? 'unset'} on ${b ?? 'unset'})`);
      continue;
    }
    const value = contrast(a, b);
    if (value < floor) fail(`${label} theme: ${fg} on ${bg} is ${value.toFixed(2)}:1, WCAG needs ${floor}:1`);
  }
}

// Text on a ground the accent tints, which the pairs above cannot see: the
// hero at its gradient's peak, which axe cannot measure through the gradient
// and the grid laid over it, and the plan's chips over its header and its rows.
// Each tint is read out of its own rule.
function tinted(ground, tint, share) {
  const channels = (hex) => [1, 3, 5].map((i) => parseInt(hex.substr(i, 2), 16));
  const [g, t] = [channels(ground), channels(tint)];
  return `#${g.map((c, i) => Math.round(c * (1 - share) + t[i] * share).toString(16).padStart(2, '0')).join('')}`;
}
function tintOf(rule) {
  const block = css.match(rule)?.[1] ?? '';
  return Math.max(...[...block.matchAll(/var\(--accent\) (\d+)%/g)].map((m) => Number(m[1])));
}
const TINTED = [
  ['the hero', tintOf(/^\.hero \{([\s\S]*?)^\}/m), ['--bg'], ['--text', '--text-soft', '--accent-text']],
  ['a chip', tintOf(/^\.chip\.is-go \{([^}]*)\}/m), ['--bg-raised', '--bg-card'], ['--accent-text']],
  ['the match mode in force', tintOf(/^\.rule-mode \.on \{([^}]*)\}/m), ['--bg-card'], ['--accent-text']],
];
for (const [what, tint, grounds, texts] of TINTED) {
  if (!Number.isFinite(tint)) {
    fail(`the ground of ${what} cannot be read out of its rule`);
    continue;
  }
  for (const [label, palette] of [['light', light], ['dark', dark]]) {
    for (const base of grounds) {
      const ground = tinted(palette[base], palette['--accent'], tint / 100);
      for (const fg of texts) {
        const value = contrast(palette[fg], ground);
        if (value < 4.5) fail(`${label} theme: ${fg} on ${what} over ${base} is ${value.toFixed(2)}:1, WCAG needs 4.5:1`);
      }
    }
  }
}

// A label and its value, or the columns of a band, run together as one word
// where only CSS keeps them apart: a screen reader and a copy read
// "ReadsRadarr". A space in the markup separates them for both.
let bandsRead = 0;
for (const [file, html] of Object.entries(pages)) {
  for (const [block] of html.matchAll(/<p class="(?:flow-k|objection objection-head|plan-legend|gates-legend)">[\s\S]*?<\/p>/g)) {
    bandsRead++;
    if (/<\/(?:i|span)>(?:<span|[^\s<])|[^\s>]<span\b/.test(block)) fail(`${file}: a label runs into what follows it: ${block.slice(0, 90)}`);
  }
}
if (bandsRead < 8) fail(`read ${bandsRead} label band(s), so the run-together check is reading almost nothing`);

// The hero's plan the same way: a rule's number and its name, and a move's two
// folders, which the arrow between them parts for the eye alone.
let planCellsRead = 0;
for (const [file, html] of Object.entries(pages)) {
  for (const [cell] of html.matchAll(/<td class="plan-(?:rule|dest)">[\s\S]*?<\/td>/g)) {
    planCellsRead++;
    if (/<\/b>[^\s]/.test(cell)) fail(`${file}: a rule's number runs into its name: ${cell.slice(0, 90)}`);
    if (cell.includes('class="arrow"') && !cell.includes('class="sr-only"')) {
      fail(`${file}: a move's folders run together for a screen reader: ${cell.slice(0, 90)}`);
    }
  }
}
if (planCellsRead < 40) fail(`read ${planCellsRead} plan cell(s), so the plan check is reading almost nothing`);

// The page opens dark, and the browser's bar follows the page, never the
// system: every page stamps `data-theme="dark"`, carries one `theme-color`
// reading the dark ground, and `site.js` writes the light ground once a
// visitor picks it. A pair switched by `prefers-color-scheme` draws a light
// bar over a dark page whenever the system is light.
for (const [file, html] of Object.entries(pages)) {
  if (!/<html[^>]* data-theme="dark"/.test(html)) fail(`${file}: <html> does not open in the dark theme`);
  const colours = [...html.matchAll(/<meta name="theme-color"([^>]*)>/g)].map((m) => m[1]);
  if (colours.length !== 1 || !colours[0].includes(`content="${dark['--bg']}"`) || colours[0].includes('media=')) {
    fail(`${file}: theme-color must be one tag reading the dark ground ${dark['--bg']}, found ${colours.length}`);
  }
}
for (const ground of [light['--bg'], dark['--bg']]) {
  if (!siteScript.includes(`'${ground}'`)) fail(`site.js never writes the ground ${ground} into theme-color`);
}

// `--focus` is the one ring colour measured above. A ring drawn in another
// colour is one nothing measures, and the accent on the light ground is far
// below 3:1. `Highlight` is the exception: a system colour, used in forced
// colours alone, where the reader's own palette decides the contrast.
const unmeasuredRings = [...css.matchAll(/outline(?:-color)?:\s*([^;]+);/g)]
  .map((m) => m[1].trim())
  .filter((value) => !/^(none|0)$/.test(value) && !value.includes('var(--focus)') && !/\bHighlight$/.test(value));
if (unmeasuredRings.length) {
  fail(`site.css draws a ring in a colour other than --focus: ${unmeasuredRings.join(', ')}`);
}

// ------------------------------------------------- immutable means fingerprinted
// `immutable` for a year is a promise that the bytes at this URL never change.
// Astro fingerprints what it builds, so `/_astro/*` can keep it. Everything
// under `/assets/` is hand-placed and keeps its name, and a re-captured
// screenshot replaces its file under the same name: cached as immutable, the
// corrected file never reaches a returning visitor.
//
// The rule is the *name*, not the directory: every file under `/assets/`
// without a fingerprint needs a bounded rule of its own in `_headers`, so a
// file added there fails the build until it is given one.
{
  const immutable = new Set();
  const bounded = new Set();
  let rule = null;
  for (const line of headers.split('\n')) {
    const path = line.match(/^(\/\S*)\s*$/)?.[1];
    if (path) {
      rule = path;
      continue;
    }
    if (!rule || !/cache-control/i.test(line)) continue;
    (/immutable/i.test(line) ? immutable : bounded).add(rule);
  }
  if (!immutable.size) fail('no `immutable` rule in _headers: the parser read nothing');

  const fingerprinted = /[.-][0-9A-Za-z_-]{8,}\.[a-z0-9]+$/;
  const served = [];
  const walk = (dir) => {
    for (const entry of readdirSync(join(DIST, dir), { withFileTypes: true })) {
      const at = `${dir}/${entry.name}`;
      if (entry.isDirectory()) walk(at);
      else served.push(at);
    }
  };
  walk('assets');
  if (served.length < 5) fail(`only ${served.length} file(s) found under /assets: the walk is wrong`);

  for (const file of served) {
    const url = `/${file}`;
    if (fingerprinted.test(url)) continue;
    const covered = [...bounded].some(
      (pattern) => pattern === url || (pattern.endsWith('*') && url.startsWith(pattern.slice(0, -1))),
    );
    if (!covered) {
      fail(
        `${url} carries no fingerprint and no bounded Cache-Control rule in _headers: ` +
          'every unfingerprinted file under /assets needs one, or a replacement in place stays unseen',
      );
    }
  }
}

if (failures.length) {
  console.error(`\n${failures.length} problem(s):\n`);
  for (const problem of failures) console.error(`  - ${problem}`);
  process.exit(1);
}
console.log(`site checks passed (origin: ${ORIGIN})`);
