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
