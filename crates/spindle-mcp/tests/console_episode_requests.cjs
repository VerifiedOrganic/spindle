// Run: node --test crates/spindle-mcp/tests/console_episode_requests.cjs
const assert = require('node:assert/strict');
const test = require('node:test');
const {makeConsole, settle} = require('./fixture_console.cjs');

async function seriesConsole() {
  const ui = makeConsole();
  await settle();
  ui.request('get_series_status').resolve({
    episodes: [{
      book_number: 1, chapter_number: 2, title: 'Episode two', ready: true,
      latest_release_id: 'release:2', word_count: 3, release_revision: 2,
    }],
  });
  await settle();
  return ui;
}

const readerReview = {
  outcome: {engagement: 'engaged', notes: 'Newer result'},
  memory: {unread_prior_chapters: []},
};

for (const [action, tool] of [
  ['preview', 'prepare_episode_release'],
  ['release', 'get_episode_release'],
  ['read', 'read_episode'],
]) {
  test('episode ' + action + ' failures show retry guidance', async () => {
    const ui = await seriesConsole();
    ui.element('series-out').querySelector('[data-' + action + ']').click();
    await settle();
    ui.request(tool).reject(new Error('Connection lost'));
    await settle();
    const detail = ui.element('episode-detail');
    assert.match(detail.innerHTML, /Connection lost/);
    assert.match(detail.innerHTML, /retry/);
    assert.equal(detail.scrolled, true);
  });
}

test('an old episode error cannot replace a newer reader review', async () => {
  const ui = await seriesConsole();
  ui.element('series-out').querySelector('[data-preview]').click();
  await settle();
  const old = ui.request('prepare_episode_release');
  ui.element('series-out').querySelector('[data-read]').click();
  await settle();
  ui.request('read_episode').resolve(readerReview);
  await settle();
  old.reject(new Error('Old failure'));
  await settle();
  assert.match(ui.element('episode-detail').innerHTML, /Newer result/);
  assert.doesNotMatch(ui.element('episode-detail').innerHTML, /Old failure/);
});

test('an episode response for the old project leaves the new project detail empty', async () => {
  const ui = await seriesConsole();
  ui.element('series-out').querySelector('[data-read]').click();
  await settle();
  const old = ui.request('read_episode');
  ui.select('series-project', 'project:B');
  await settle();
  old.resolve(readerReview);
  await settle();
  assert.equal(ui.element('episode-detail').innerHTML, '');
});

async function readResult(outcome, memory = {}) {
  const ui = await seriesConsole();
  ui.element('series-out').querySelector('[data-read]').click();
  await settle();
  ui.request('read_episode').resolve({
    outcome: {engagement: 'steady', notes: '', ...outcome},
    memory: {unread_prior_chapters: [], ...memory},
  });
  await settle();
  return ui.element('episode-detail').innerHTML;
}

test('a saved steady reading can still end in a stop with an exact passage', async () => {
  const body = await readResult({
    status: 'read',
    reactions: {
      decision: 'stop',
      reason: 'The key has no cost & the ferryman <vanishes>.',
      observations: [
        {kind: 'confusion', description: 'Who paid <twice>?', scene_order: 8,
         evidence: {scene_id: 'scene:quay', exact_quote: 'She held <two> tickets.'}},
        {kind: 'curiosity', description: 'Who kept the change?', scene_order: 4},
      ],
    },
  }, {cached: true});
  assert.match(body, /Previously saved reading/);
  assert.match(body, /steady/);
  assert.match(body, /Stop/);
  assert.match(body, /The key has no cost &amp; the ferryman &lt;vanishes&gt;\./);
  assert.match(body, /confusion/i);
  assert.match(body, /Who paid &lt;twice&gt;\?/);
  assert.match(body, /Scene 8/);
  assert.match(body, /<blockquote>She held &lt;two&gt; tickets\.<\/blockquote>/);
  assert.match(body, /curiosity/i);
  assert.match(body, /Who kept the change\?/);
  assert.match(body, /No verified passage/);
  assert.doesNotMatch(body, /<vanishes>|<twice>|<two>|Scene 4/);
});

test('partial feedback describes only the available prose and keeps a stated pause', async () => {
  const body = await readResult({
    status: 'partial', reactions: {decision: 'pause', reason: 'I need a breather.'},
  }, {unread_prior_chapters: ['1:1']});
  assert.match(body, /Pause/);
  assert.match(body, /I need a breather\./);
  assert.match(body, /part of this chapter/i);
  assert.match(body, /earlier chapters/);
  assert.doesNotMatch(body, /New reading/);
});

test('an absent decision never becomes a vote based on engagement', async () => {
  const legacy = await readResult({notes: 'Earlier format.'});
  const reasonOnly = await readResult({status: 'read', reactions: {reason: 'The quiet worked.'}});
  assert.match(legacy, /Earlier format\./);
  assert.match(reasonOnly, /The quiet worked\./);
  for (const body of [legacy, reasonOnly]) {
    assert.doesNotMatch(body, /\b(?:Stop|Pause|Continue)\b/);
  }
  const next = await readResult({status: 'read', reactions: {decision: 'continue'}});
  assert.match(next, /Continue/);
  assert.match(next, /New reading/);
});

test('a skipped or unparsed attempt is not presented as new reader feedback', async () => {
  const skipped = await readResult({status: 'skipped', engagement: 'skipped', skip_reason: 'No prose'});
  const invalid = await readResult({status: 'unparsed', engagement: 'unparsed', notes: 'An earlier note.'});
  assert.match(skipped, /No prose/);
  assert.match(invalid, /Earlier notes/);
  assert.match(invalid, /An earlier note\./);
  for (const body of [skipped, invalid]) {
    assert.doesNotMatch(body, /New reading|Previously saved reading|\b(?:Stop|Pause|Continue)\b/);
  }
});
