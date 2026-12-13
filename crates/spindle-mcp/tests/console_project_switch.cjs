// Run from the repository root:
// node --test crates/spindle-mcp/tests/console_project_switch.cjs
const assert = require('node:assert/strict');
const test = require('node:test');
const {makeConsole, projects, settle} = require('./fixture_console.cjs');

const manuscriptUrl = (project, book) => '/console/api/manuscript?project_id=project%3A' + project + '&book_number=' + book;
const statusUrl = project => '/console/api/status?project_id=project%3A' + project;
const manuscript = markdown => ({markdown, scene_count: 1, word_count: 3});
const runStatus = id => ({run_present: true, run: {run_id: id, chapters: [], checkpoint_reports: []}});
const series = (title, next_offset = null) => ({
  published_through: null, released_episodes: 0, ready_backlog: 1, draft_backlog: 0, next_offset,
  episodes: [{title, book_number: 1, chapter_number: 2, word_count: 100, ready: true, blocking_issues: []}],
});
const editorialOwner = {project_id: 'project:A', branch_id: 'branch:A'};
const editorial = (...ids) => ({
  total: ids.length, next_offset: null,
  items: ids.map(id => ({item: {...editorialOwner, id, revision: 4, book_number: 1, chapter_number: 2, description: id, status: 'open', scene_ids: [], decisions: []}, current_source_hash: 'chapter-hash', source_changed: false})),
});
const editorialItem = (id, status) => {
  const page = editorial(id);
  page.items[0].item.status = status;
  return page;
};
const editorialConcern = (id, revision = 4, hash = 'source-v1') => ({
  item: {
    ...editorialOwner, id, revision, book_number: 1, chapter_number: 2, description: id, scene_ids: [],
    source_hash: 'source-original', status: revision === 4 ? 'open' : 'deferred',
    decisions: revision === 4 ? [] : [{status: 'deferred', note: 'Other operator deferred it', recorded_at: '2026-01-01'}],
  },
  current_source_hash: hash,
  source_changed: true,
});
const editorialPage = (...items) => ({total: items.length, next_offset: null, items});
const editorialPreview = (concern, markdown) => editorialPage({...concern, chapter_preview: {markdown}});
const preview = title => ({
  snapshot: {title, word_count: 3, markdown: title},
  source_hash: 'preview-hash', previous_release_id: null, blocking_issues: [],
});
const release = title => ({
  id: 'release:1', revision: 1, released_at: '2026-01-01', note: null, previous_release_id: null,
  snapshot: {title, book_number: 1, chapter_number: 2, word_count: 3, markdown: title},
});

for (const [pane, endpoint, collection, tool, decisionKey] of [
  ['canon', 'canon_deltas', 'deltas', 'decide_canon_deltas', 'delta_id'],
  ['plan', 'plan_amendments', 'amendments', 'decide_plan_amendments', 'amendment_id'],
]) {
  const queueUrl = project => '/console/api/' + endpoint + '?project_id=project%3A' + project + '&status=staged';
  const proposal = (...ids) => ({[collection]: ids.map(id => ({id, payload: {}}))});
  const pick = (ui, project) => ui.select(pane + '-project', 'project:' + project);
  const box = ui => ui.element(pane + '-out');
  const apply = ui => box(ui).querySelector('[data-queue]');
  const decisions = ui => ui.calls.filter(call => call.name === tool);
  const approval = id => ({name: tool, args: {
    project_id: 'project:A', decided_by: 'operator', decisions: [{action: 'apply', [decisionKey]: id}],
  }});

  for (const holdProjects of [false, true]) {
    const scenario = holdProjects ? 'with late unrelated pickers' : 'with all pickers ready';
    test(pane + ' submits the current approval after MCP initialization ' + scenario, async () => {
      const ui = makeConsole({holdProjects, holdInitialization: true});
      const activePicker = pane === 'canon' ? 5 : 6;
      const pickers = holdProjects ? Array.from({length: 7}, () => ui.request('/console/api/projects')) : [];
      if (holdProjects) pickers[activePicker].resolve({projects});
      await settle();

      ui.switchPane(pane);
      ui.request(queueUrl('A')).resolve(proposal('untouched-current-item'));
      await settle();
      apply(ui).click();
      assert.deepEqual(decisions(ui), [], 'the click is held inside MCP initialization');

      pickers.forEach((picker, i) => { if (i !== activePicker) picker.resolve({projects}); });
      await settle();
      assert.equal(ui.element(pane + '-project').value, 'project:A');
      ui.finishInitialization();
      await settle();
      assert.deepEqual(decisions(ui), [approval('untouched-current-item')]);
      ui.request(tool).resolve({results: [{outcome: 'applied'}]});
      await settle();
      ui.request(queueUrl('A')).resolve(proposal());
      await settle();
      assert.equal(apply(ui), null);
      assert.match(ui.element('feedback').textContent, /applied/);
    });
  }

  test(pane + ' drops an unsent approval when a refresh replaces its row in the same visit', async () => {
    const ui = makeConsole({holdInitialization: true});
    await settle();
    ui.switchPane(pane);
    ui.request(queueUrl('A')).resolve(proposal('first-row'));
    await settle();
    apply(ui).click();
    ui.element(pane + '-refresh').click();
    ui.request(queueUrl('A')).resolve(proposal('refreshed-row'));
    await settle();
    ui.finishInitialization();
    await settle();
    assert.deepEqual(decisions(ui), []);
    assert.equal(apply(ui).dataset.id, 'refreshed-row');
  });

  for (const succeeded of [true, false]) {
    const outcome = succeeded ? 'reconciles a second successful approval' : 'shows a second approval failure';
    test(pane + ' ' + outcome + ' after the earlier approval refresh', async () => {
      const ui = makeConsole();
      await settle();
      ui.switchPane(pane);
      ui.request(queueUrl('A')).resolve(proposal('first', 'second'));
      await settle();
      const buttons = box(ui).querySelectorAll('[data-queue]');
      buttons[0].click();
      buttons[2].click();
      await settle();
      assert.deepEqual(decisions(ui), [approval('first'), approval('second')]);
      const first = ui.request(tool);
      const second = ui.request(tool);

      first.resolve({results: [{outcome: 'applied'}]});
      await settle();
      ui.request(queueUrl('A')).resolve(proposal('second'));
      await settle();
      assert.equal(apply(ui).dataset.id, 'second');

      if (succeeded) second.resolve({results: [{outcome: 'applied'}]});
      else second.resolve({results: [{outcome: 'failed', error: 'Second decision failed'}]});
      await settle();
      const refreshes = ui.requests.filter(request => request.key === queueUrl('A'));
      assert.equal(refreshes.length, succeeded ? 1 : 0);
      if (succeeded) {
        ui.request(queueUrl('A')).resolve(proposal());
        await settle();
        assert.equal(apply(ui), null, 'the applied item must no longer appear staged');
      } else {
        assert.equal(apply(ui).dataset.id, 'second');
        assert.match(ui.element('feedback').textContent, /Second decision failed/);
      }
    });
  }

  test(pane + ' reconciles an approval after reselecting the same pane', async () => {
    const ui = makeConsole();
    await settle();
    ui.switchPane(pane);
    ui.request(queueUrl('A')).resolve(proposal('current-item'));
    await settle();
    apply(ui).click();
    await settle();
    const pending = ui.request(tool);

    ui.switchPane(pane);
    ui.request(queueUrl('A')).resolve(proposal('current-item'));
    await settle();
    pending.resolve({results: [{outcome: 'applied'}]});
    await settle();
    assert.equal(ui.requests.filter(request => request.key === queueUrl('A')).length, 1);
    ui.request(queueUrl('A')).resolve(proposal());
    await settle();
    assert.equal(apply(ui), null);
    assert.deepEqual(decisions(ui), [approval('current-item')]);
  });

  test('approval_after_project_switch in ' + pane, async () => {
    const ui = makeConsole({holdInitialization: true});
    await settle();
    ui.switchPane(pane);
    ui.request(queueUrl('A')).resolve(proposal('original-A'));
    await settle();
    const stale = apply(ui);
    stale.click();
    assert.deepEqual(decisions(ui), [], 'the original approval is waiting for MCP');

    pick(ui, 'B');
    const firstB = ui.request(queueUrl('B'));
    pick(ui, 'A');
    const nextA = ui.request(queueUrl('A'));
    pick(ui, 'B');
    ui.request(queueUrl('B')).resolve(proposal('current-B'));
    await settle();
    const current = apply(ui);
    nextA.resolve(proposal('late-A'));
    firstB.resolve(proposal('late-B'));
    await settle();
    assert.equal(apply(ui), current);
    assert.match(box(ui).innerHTML, /data-project="project:B" data-id="current-B"/);
    assert.equal(stale.isConnected, false);

    current.click();
    ui.finishInitialization();
    await settle();
    assert.deepEqual(decisions(ui), [{
      name: tool,
      args: {project_id: 'project:B', decided_by: 'operator', decisions: [{action: 'apply', [decisionKey]: 'current-B'}]},
    }]);
    ui.request(tool).resolve({results: [{outcome: 'applied'}]});
    await settle();
    ui.request(queueUrl('B')).resolve(proposal());
    await settle();
    assert.equal(apply(ui), null);
    assert.equal(ui.element(pane + '-project').value, 'project:B');
    assert.equal(decisions(ui).length, 1);
    assert.equal(ui.requests.filter(req => req.key === queueUrl('A')).length, 0);
  });

  test(pane + ' keeps project B visible and approves B after a late response for A', async () => {
    const ui = makeConsole();
    await settle();
    ui.switchPane(pane);
    const pendingA = ui.request(queueUrl('A'));
    pick(ui, 'B');
    ui.request(queueUrl('B')).resolve(proposal('proposal-B'));
    await settle();
    assert.match(box(ui).innerHTML, /data-project="project:B" data-id="proposal-B"/);

    pendingA.resolve(proposal('proposal-A'));
    await settle();
    assert.equal(ui.element(pane + '-project').value, 'project:B');
    apply(ui).click();
    await settle();
    assert.deepEqual(decisions(ui), [{
      name: tool,
      args: {project_id: 'project:B', decided_by: 'operator', decisions: [{action: 'apply', [decisionKey]: 'proposal-B'}]},
    }]);
    ui.request(tool).resolve({results: [{outcome: 'applied'}]});
    await settle();
    ui.request(queueUrl('B')).resolve({[collection]: []});
    await settle();
    assert.equal(apply(ui), null);
    assert.match(ui.element('feedback').textContent, /applied/);
  });

  test(pane + ' ignores a late error from project A', async () => {
    const ui = makeConsole();
    await settle();
    ui.switchPane(pane);
    const pendingA = ui.request(queueUrl('A'));
    pick(ui, 'B');
    ui.request(queueUrl('B')).resolve(proposal('proposal-B'));
    await settle();

    pendingA.reject(new Error('Project A request timed out'));
    await settle();
    assert.match(box(ui).innerHTML, /data-project="project:B" data-id="proposal-B"/);
  });

  test(pane + ' stale_button_after_A_B_A_submits_nothing', async () => {
    const ui = makeConsole();
    await settle();
    ui.switchPane(pane);
    ui.request(queueUrl('A')).resolve(proposal('first-A'));
    await settle();
    const oldButton = apply(ui);
    // In a browser the document can still receive the original click after the
    // target listener has changed the selection and detached the old row.
    oldButton.addEventListener('click', () => {
      pick(ui, 'B');
      pick(ui, 'A');
    }, {once: true});
    oldButton.click();
    await settle();
    assert.equal(oldButton.isConnected, false);
    assert.equal(decisions(ui).length, 0);
    ui.request(queueUrl('B')).reject(new Error('Ignore stale B'));
    ui.request(queueUrl('A')).resolve(proposal('second-A'));
    await settle();
    oldButton.click();
    await settle();
    assert.equal(decisions(ui).length, 0);
    assert.match(box(ui).innerHTML, /second-A/);
  });

  for (const succeeded of [true, false]) {
    test(pane + ' ignores a late ' + (succeeded ? 'success' : 'failure') + ' from a submitted approval after A → B → A', async () => {
      const ui = makeConsole();
      await settle();
      ui.switchPane(pane);
      ui.request(queueUrl('A')).resolve(proposal('first-A'));
      await settle();
      apply(ui).click();
      await settle();
      const approval = ui.request(tool);

      pick(ui, 'B');
      const pendingB = ui.request(queueUrl('B'));
      assert.equal(apply(ui), null);
      pick(ui, 'A');
      ui.request(queueUrl('A')).resolve(proposal('second-A'));
      await settle();
      pendingB.reject(new Error('Ignore stale B'));
      if (succeeded) approval.resolve({results: [{outcome: 'applied'}]});
      else approval.reject(new Error('Ignore stale approval error'));
      await settle();
      assert.deepEqual(decisions(ui).map(call => call.args.decisions[0][decisionKey]), ['first-A']);
      assert.equal(ui.requests.filter(r => r.key === queueUrl('A')).length, 0, 'no stale post-approval refresh');
      assert.equal(ui.element('feedback').textContent, '');
      assert.match(box(ui).innerHTML, /second-A/);
    });
  }

  test(pane + ' ignores an in-flight post-approval refresh after A → B → A', async () => {
    const ui = makeConsole();
    await settle();
    ui.switchPane(pane);
    ui.request(queueUrl('A')).resolve(proposal('first-A'));
    await settle();
    apply(ui).click();
    await settle();
    ui.request(tool).resolve({results: [{outcome: 'applied'}]});
    await settle();
    const postApproval = ui.request(queueUrl('A'));

    pick(ui, 'B');
    const pendingB = ui.request(queueUrl('B'));
    pick(ui, 'A');
    ui.request(queueUrl('A')).resolve(proposal('second-A'));
    await settle();
    pendingB.resolve(proposal('late-B'));
    postApproval.resolve(proposal('late-refresh-A'));
    await settle();
    assert.deepEqual(decisions(ui).map(call => call.args.decisions[0][decisionKey]), ['first-A']);
    assert.equal(ui.element('feedback').textContent, '');
    assert.match(box(ui).innerHTML, /second-A/);
  });
}

test('slower project pickers finish boot with the selection already made in another pane', async () => {
  const ui = makeConsole({holdProjects: true});
  const pickers = Array.from({length: 7}, () => ui.request('/console/api/projects'));
  pickers[0].resolve({projects});
  await settle();
  ui.select('series-project', 'project:B');
  await settle();
  ui.switchPane('canon');
  pickers.slice(1).forEach(picker => picker.resolve({projects}));
  await settle();
  assert.equal(ui.element('canon-project').value, 'project:B');
  assert.equal(ui.requests.filter(r => r.key === '/console/api/canon_deltas?project_id=project%3AB&status=staged').length, 1);
  assert.deepEqual(ui.calls.filter(call => call.name === 'get_series_status').map(call => call.args.project_id), ['project:B']);
});

test('manuscript retains the most recently requested book under out-of-order reads', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('manuscript');
  const bookOne = ui.request(manuscriptUrl('A', 1));
  ui.select('ms-book', '2', 'input');
  ui.element('ms-refresh').click();
  ui.request(manuscriptUrl('A', 2)).resolve(manuscript('Book two prose'));
  await settle();
  bookOne.resolve(manuscript('Book one prose'));
  await settle();
  assert.match(ui.element('ms-out').innerHTML, /Book two prose/);
  assert.doesNotMatch(ui.element('ms-out').innerHTML, /Book one prose/);
});

test('editing the manuscript book immediately invalidates the displayed prose and a pending failure', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('manuscript');
  ui.request(manuscriptUrl('A', 1)).resolve(manuscript('Book one prose'));
  await settle();
  ui.select('ms-book', '2', 'input');
  assert.doesNotMatch(ui.element('ms-out').innerHTML, /Book one prose/);
  ui.element('ms-refresh').click();
  const oldRead = ui.request(manuscriptUrl('A', 2));
  ui.select('ms-book', '1', 'input');
  ui.element('ms-refresh').click();
  ui.request(manuscriptUrl('A', 1)).resolve(manuscript('New book one prose'));
  await settle();
  oldRead.reject(new Error('Ignore old book two error'));
  await settle();
  assert.match(ui.element('ms-out').innerHTML, /New book one prose/);
  assert.doesNotMatch(ui.element('ms-out').innerHTML, /old book two error/);
});

test('late run status does not open an event source after leaving Runs', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('runs');
  const status = ui.request(statusUrl('A'));
  ui.switchPane('manuscript');
  status.resolve(runStatus('authoring_run:A'));
  await settle();
  assert.equal(ui.streams.length, 0);
  assert.equal(ui.element('sse-state').textContent, 'idle');
});

test('changing the Runs project closes the old stream and ignores its queued callbacks', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('runs');
  ui.request(statusUrl('A')).resolve(runStatus('authoring_run:A'));
  await settle();
  const oldStream = ui.streams[0];
  oldStream.onopen();
  assert.equal(ui.element('sse-state').textContent, 'live');
  ui.select('runs-project', 'project:B');
  assert.equal(oldStream.closed, true);
  ui.request(statusUrl('B')).resolve(runStatus('authoring_run:B'));
  await settle();
  const newStream = ui.streams[1];
  assert.equal(newStream.url, '/events?topic=run:authoring_run%3AB');
  newStream.onopen();
  newStream.events.get('run_started')({lastEventId: '2', data: 'Project B run'});
  oldStream.onerror();
  oldStream.events.get('run_started')({lastEventId: '1', data: 'Project A run'});
  assert.equal(ui.element('sse-state').textContent, 'live');
  assert.equal(ui.element('timeline').children.length, 1);
  assert.match(ui.element('timeline').children[0].innerHTML, /Project B run/);
  ui.switchPane('canon');
  assert.equal(newStream.closed, true);
  oldStream.onopen();
  assert.equal(ui.element('sse-state').textContent, 'idle');
});

test('an approval held by MCP initialization is discarded before dispatch after A → B → A', async () => {
  const ui = makeConsole({holdInitialization: true});
  await settle();
  ui.switchPane('canon');
  const url = project => '/console/api/canon_deltas?project_id=project%3A' + project + '&status=staged';
  ui.request(url('A')).resolve({deltas: [{id: 'first-A'}]});
  await settle();
  ui.element('canon-out').querySelector('[data-queue]').click();
  assert.equal(ui.calls.length, 0);
  ui.select('canon-project', 'project:B');
  ui.select('canon-project', 'project:A');
  ui.request(url('A')).resolve({deltas: [{id: 'second-A'}]});
  ui.finishInitialization();
  await settle();
  assert.equal(ui.calls.filter(call => call.name === 'decide_canon_deltas').length, 0);
  assert.match(ui.element('canon-out').innerHTML, /second-A/);
});

test('a canceled Canon approval does not report a later MCP initialization failure to the refreshed queue', async () => {
  const ui = makeConsole({holdInitialization: true});
  await settle();
  ui.switchPane('canon');
  const url = '/console/api/canon_deltas?project_id=project%3AA&status=staged';
  ui.request(url).resolve({deltas: [{id: 'first-row'}]});
  await settle();
  ui.element('canon-out').querySelector('[data-queue]').click();
  ui.element('canon-refresh').click();
  ui.request(url).resolve({deltas: [{id: 'second-row'}]});
  await settle();
  ui.failInitialization(new Error('old initialization failure'));
  await settle();
  assert.equal(ui.calls.filter(call => call.name === 'decide_canon_deltas').length, 0);
  assert.equal(ui.element('feedback').textContent, '');
  assert.match(ui.element('canon-out').innerHTML, /second-row/);
});

test('a detached Series episode action cannot read or prepare a release after returning to the project', async () => {
  const ui = makeConsole();
  await settle();
  ui.request('get_series_status').resolve(series('First A', 30));
  await settle();
  const list = ui.element('series-out');
  const oldPreview = list.querySelector('[data-preview]');
  const oldRead = list.querySelector('[data-read]');
  const oldNext = list.children.find(n => n.children.some(b => b.textContent === 'Next')).children[1];
  ui.select('series-project', 'project:B');
  await settle();
  const pendingB = ui.request('get_series_status');
  ui.select('series-project', 'project:A');
  await settle();
  ui.request('get_series_status').resolve(series('Second A'));
  pendingB.resolve(series('Late B'));
  await settle();
  assert.equal(oldPreview.isConnected, false);
  const before = ui.calls.length;
  oldPreview.click();
  oldRead.click();
  oldNext.click();
  await settle();
  assert.equal(ui.calls.length, before);
  assert.match(list.innerHTML, /Second A/);

  list.querySelector('[data-preview]').click();
  await settle();
  ui.request('prepare_episode_release').resolve(preview('Second A preview'));
  await settle();
  assert.match(ui.element('episode-detail').innerHTML, /Second A preview/);
});

test('leaving Series during the release refresh prevents a late release-detail request', async () => {
  const ui = makeConsole();
  await settle();
  ui.request('get_series_status').resolve(series('Current A'));
  await settle();
  ui.element('series-out').querySelector('[data-preview]').click();
  await settle();
  ui.request('prepare_episode_release').resolve(preview('Current A'));
  await settle();
  ui.element('record-release').click();
  await settle();
  ui.request('release_episode').resolve(release('Current A'));
  await settle();
  const refresh = ui.request('get_series_status');
  ui.switchPane('editorial');
  refresh.resolve(series('Hidden A'));
  await settle();
  assert.equal(ui.calls.filter(call => call.name === 'get_episode_release').length, 0);
  assert.doesNotMatch(ui.element('episode-detail').innerHTML, /Hidden A/);
});

test('a current release refresh loads the exact recorded release and shows its prose', async () => {
  const ui = makeConsole();
  await settle();
  ui.request('get_series_status').resolve(series('Current A'));
  await settle();
  ui.element('series-out').querySelector('[data-preview]').click();
  await settle();
  ui.request('prepare_episode_release').resolve(preview('Current A'));
  await settle();
  ui.element('record-release').click();
  await settle();
  assert.deepEqual(ui.calls.filter(call => call.name === 'release_episode').map(call => call.args), [{
    project_id: 'project:A', book_number: 1, chapter_number: 2, expected_source_hash: 'preview-hash', previous_release_id: null, note: null,
  }]);
  ui.request('release_episode').resolve(release('Current A'));
  await settle();
  ui.request('get_series_status').resolve(series('Current A'));
  await settle();
  assert.deepEqual(ui.calls.filter(call => call.name === 'get_episode_release').map(call => call.args), [{release_id: 'release:1'}]);
  ui.request('get_episode_release').resolve(release('Current A'));
  await settle();
  assert.match(ui.element('episode-detail').innerHTML, /Current A · revision 1/);
});

test('usage leaves no late error from a hidden Series view', async () => {
  const ui = makeConsole();
  await settle();
  ui.request('get_series_status').resolve(series('A'));
  await settle();
  ui.element('usage').open = true;
  ui.element('usage').dispatch('toggle');
  await settle();
  const usage = ui.request('get_model_usage');
  ui.switchPane('threads');
  usage.reject(new Error('Ignore hidden usage'));
  await settle();
  assert.equal(ui.element('usage-out').innerHTML, '');
});

test('a detached Editorial row cannot read or save against a later filter view', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('first-item'));
  await settle();
  const box = ui.element('editorial-out');
  const oldRead = box.querySelector('[data-inspect]');
  const oldSave = box.querySelector('[data-editorial]');
  ui.select('editorial-filter', 'open');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('second-item'));
  await settle();
  oldRead.click();
  oldSave.click();
  await settle();
  assert.equal(ui.calls.filter(call => call.args?.preview_item_id || ['compile_manuscript', 'decide_editorial_item'].includes(call.name)).length, 0);
  box.querySelector('[data-editorial]').click();
  await settle();
  assert.deepEqual(ui.calls.filter(call => call.name === 'decide_editorial_item').map(call => call.args), [{
    project_id: 'project:A', item_id: 'second-item', expected_revision: 4, reviewed_source_hash: 'chapter-hash', status: 'accepted', note: '',
  }]);
});

test('late Editorial decisions and reads cannot refresh or overwrite the newly selected project', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('A concern'));
  await settle();
  const box = ui.element('editorial-out');
  box.querySelector('[data-inspect]').click();
  box.querySelector('[data-editorial]').click();
  await settle();
  const read = ui.request('get_editorial_queue');
  const decision = ui.request('decide_editorial_item');
  ui.select('editorial-project', 'project:B');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('B concern'));
  await settle();
  read.resolve(editorialPreview(editorial('A concern').items[0], 'Old A prose'));
  decision.resolve({status: 'accepted'});
  await settle();
  assert.equal(ui.calls.filter(call => call.name === 'get_editorial_queue' && !call.args.preview_item_id).length, 2);
  assert.equal(ui.element('feedback').textContent, '');
  assert.equal(ui.element('editorial-prose-0').innerHTML, '');
  assert.match(box.innerHTML, /B concern/);
});

test('Editorial reconciles a second saved decision after its current queue has refreshed', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('first-item', 'second-item'));
  await settle();
  const box = ui.element('editorial-out');
  box.querySelectorAll('[data-editorial]').forEach(button => button.click());
  await settle();
  assert.deepEqual(ui.calls.filter(call => call.name === 'decide_editorial_item').map(call => call.args.item_id), ['first-item', 'second-item']);
  const first = ui.request('decide_editorial_item');
  const second = ui.request('decide_editorial_item');
  first.resolve({status: 'accepted'});
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('second-item'));
  await settle();
  assert.match(box.innerHTML, /second-item/);
  second.resolve({status: 'accepted'});
  await settle();
  assert.equal(ui.requests.filter(request => request.key === 'get_editorial_queue').length, 1);
  ui.request('get_editorial_queue').resolve(editorial());
  await settle();
  assert.doesNotMatch(box.innerHTML, /second-item/);
});

test('a late Editorial decision does not discard a draft in an unrelated filter', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.select('editorial-filter', 'accepted');
  await settle();
  const initial = ui.request('get_editorial_queue');
  ui.request('get_editorial_queue').resolve(editorialItem('old-accepted-item', 'accepted'));
  initial.resolve(editorial());
  await settle();
  ui.element('editorial-status-0').value = 'dismissed';
  ui.element('editorial-out').querySelector('[data-editorial]').click();
  await settle();
  const pending = ui.request('decide_editorial_item');
  assert.deepEqual(ui.calls.filter(call => call.name === 'decide_editorial_item').map(call => call.args), [{
    project_id: 'project:A', item_id: 'old-accepted-item', expected_revision: 4,
    reviewed_source_hash: 'chapter-hash', status: 'dismissed', note: '',
  }]);

  ui.select('editorial-filter', 'deferred');
  await settle();
  assert.equal(ui.calls.filter(call => call.name === 'get_editorial_queue').at(-1).args.status, 'deferred');
  ui.request('get_editorial_queue').resolve(editorialItem('current-deferred-item', 'deferred'));
  await settle();
  const note = ui.element('editorial-note-0');
  assert.equal(note.isConnected, true);
  note.value = 'An unsaved revision note for the current concern';

  pending.resolve({status: 'dismissed'});
  await settle();
  const refresh = ui.requests.find(request => request.key === 'get_editorial_queue');
  if (refresh) refresh.resolve(editorialItem('current-deferred-item', 'deferred'));
  await settle();
  assert.match(ui.element('editorial-out').innerHTML, /current-deferred-item/);
  assert.equal(ui.element('editorial-note-0').value, 'An unsaved revision note for the current concern');
  assert.equal(refresh, undefined, 'an obsolete filtered selection must not refresh the current list');
});

test('Editorial preserves drafts by item while reconciling a decision in the current filter', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('saved-item', 'draft-item', 'different-item'));
  await settle();
  const box = ui.element('editorial-out');
  ui.element('editorial-note-0').value = 'This note is submitted';
  box.querySelector('[data-editorial]').click();
  await settle();
  const pending = ui.request('decide_editorial_item');
  assert.equal(ui.calls.filter(call => call.name === 'decide_editorial_item')[0].args.note, 'This note is submitted');
  ui.element('editorial-note-1').value = 'Other draft';
  ui.element('editorial-status-1').value = 'deferred';

  pending.resolve({status: 'accepted'});
  await settle();
  const refresh = ui.request('get_editorial_queue');
  const draftEditor = ui.element('editorial-note-1');
  assert.ok(draftEditor?.isConnected, 'the operator can keep editing while reconciliation is pending');
  draftEditor.value += ' still being edited';
  draftEditor.focus();
  draftEditor.setSelectionRange(6, 11, 'backward');
  refresh.resolve(editorial('different-item', 'saved-item', 'draft-item'));
  await settle();

  assert.equal(ui.element('editorial-note-0').value, '');
  assert.equal(ui.element('editorial-note-1').value, '', 'the submitted note is cleared on the saved item');
  assert.equal(ui.element('editorial-note-2').value, 'Other draft still being edited');
  assert.equal(ui.element('editorial-status-2').value, 'deferred');
  assert.equal(ui.activeElement, ui.element('editorial-note-2'));
  assert.deepEqual([ui.activeElement.selectionStart, ui.activeElement.selectionEnd, ui.activeElement.selectionDirection], [6, 11, 'backward']);
});

test('Editorial preserves edits entered on an item after its submitted note was sent', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('saved-item'));
  await settle();
  const note = ui.element('editorial-note-0');
  note.value = 'Submitted note';
  ui.element('editorial-out').querySelector('[data-editorial]').click();
  await settle();
  const pending = ui.request('decide_editorial_item');
  const sent = ui.calls.filter(call => call.name === 'decide_editorial_item');
  assert.deepEqual(sent.map(call => call.args.note), ['Submitted note']);
  note.value = 'New unsaved edits';
  pending.resolve({status: 'accepted'});
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('saved-item'));
  await settle();
  assert.equal(ui.element('editorial-note-0').value, 'New unsaved edits');
});

test('a failed Editorial reconciliation leaves the working editor and its draft visible', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  ui.request('get_editorial_queue').resolve(editorial('saved-item', 'draft-item'));
  await settle();
  ui.element('editorial-note-1').value = 'Still unsaved';
  ui.element('editorial-out').querySelector('[data-editorial]').click();
  await settle();
  ui.request('decide_editorial_item').resolve({status: 'accepted'});
  await settle();
  ui.request('get_editorial_queue').reject(new Error('queue read failed'));
  await settle();
  assert.equal(ui.element('editorial-note-1')?.value, 'Still unsaved');
  assert.match(ui.element('feedback').textContent, /queue read failed/);
});

const draftResolution = 'The change in the source I inspected resolved this concern';
const draftApprovals = ui => ui.calls.filter(c => c.name === 'decide_editorial_item' && c.args.item_id === 'draft-item');

async function reconcileDraftBasis(revision, hash) {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  const page = (draftRevision, draftHash) => editorialPage(
    editorialConcern('draft-item', draftRevision, draftHash), editorialConcern('another-save'),
  );
  ui.request('get_editorial_queue').resolve(editorialPage(
    editorialConcern('unrelated-save'), editorialConcern('draft-item'), editorialConcern('another-save'),
  ));
  await settle();

  const box = ui.element('editorial-out');
  assert.match(box.innerHTML, /The source has changed since this concern was raised/);
  box.querySelectorAll('[data-inspect]')[1].click();
  await settle();
  ui.request('get_editorial_queue').resolve(editorialPreview(editorialConcern('draft-item'), 'Source v1 inspected for the resolution'));
  await settle();
  assert.match(ui.element('editorial-prose-1').innerHTML, /Source v1 inspected/);
  ui.element('editorial-note-1').value = draftResolution;
  ui.element('editorial-status-1').value = 'resolved';
  ui.element('editorial-note-0').value = 'Independent revision request';
  box.querySelectorAll('[data-editorial]')[0].click();
  await settle();
  assert.deepEqual(ui.calls.filter(c => c.name === 'decide_editorial_item').map(c => c.args.item_id), ['unrelated-save']);
  ui.request('decide_editorial_item').resolve({status: 'accepted'});
  await settle();
  ui.request('get_editorial_queue').resolve(page(revision, hash));
  await settle();
  return {ui, box, page};
}

for (const [label, revision, hash] of [
  ['a changed source hash', 4, 'source-v2'],
  ['an externally changed item revision', 5, 'source-v1'],
]) {
  test('Editorial retains the review basis of a carried draft across ' + label, async () => {
    const {ui, box, page} = await reconcileDraftBasis(revision, hash);
    const save = () => box.querySelectorAll('[data-editorial]')[0];
    const confirm = () => box.querySelectorAll('[data-confirm]')[0];
    assert.equal(ui.calls.filter(c => c.args?.preview_item_id === 'draft-item').length, 1);
    save().click();
    await settle();
    assert.deepEqual(draftApprovals(ui), [], 'the refreshed optimistic identity has not been reviewed');
    assert.equal(ui.element('editorial-note-0').value, draftResolution);
    assert.equal(ui.element('editorial-status-0').value, 'resolved');
    assert.equal(save().disabled, true);
    assert.equal(confirm().hidden, true);

    // A second refresh with the same new basis cannot silently clear the gate.
    box.querySelectorAll('[data-editorial]')[1].click();
    await settle();
    ui.request('decide_editorial_item').resolve({status: 'accepted'});
    await settle();
    ui.request('get_editorial_queue').resolve(page(revision, hash));
    await settle();
    assert.equal(ui.element('editorial-note-0').value, draftResolution);
    assert.equal(ui.element('editorial-status-0').value, 'resolved');
    assert.equal(save().disabled, true);

    box.querySelectorAll('[data-inspect]')[0].click();
    await settle();
    assert.equal(confirm().hidden, true, 'a pending chapter read cannot authorize a save');
    assert.deepEqual(ui.calls.at(-1).args, {
      project_id: 'project:A', branch_id: 'branch:A', status: null, offset: 0, limit: 30, preview_item_id: 'draft-item',
    });
    ui.request('get_editorial_queue').resolve(editorialPreview(editorialConcern('draft-item', revision, hash), 'The updated chapter for review'));
    await settle();
    assert.match(ui.element('editorial-prose-0').innerHTML, /updated chapter for review/);
    assert.equal(save().disabled, true, 'loading the chapter is not itself operator approval');
    assert.equal(confirm().hidden, false);
    confirm().click();
    assert.equal(ui.element('editorial-note-0').value, draftResolution);
    assert.equal(ui.element('editorial-status-0').value, 'resolved');
    assert.deepEqual(draftApprovals(ui), [], 'confirming the review does not save the decision');
    assert.equal(save().disabled, false);
    save().click();
    await settle();
    assert.deepEqual(draftApprovals(ui).map(call => call.args), [{
      project_id: 'project:A', item_id: 'draft-item', expected_revision: revision,
      reviewed_source_hash: hash, status: 'resolved', note: draftResolution,
    }]);
  });
}

test('Editorial sends an unchanged-basis draft directly after reconciliation', async () => {
  const {ui, box} = await reconcileDraftBasis(4, 'source-v1');
  box.querySelectorAll('[data-editorial]')[0].click();
  await settle();
  assert.deepEqual(draftApprovals(ui).map(call => call.args), [{
    project_id: 'project:A', item_id: 'draft-item', expected_revision: 4,
    reviewed_source_hash: 'source-v1', status: 'resolved', note: draftResolution,
  }]);
});

test('refreshing the same Editorial filter preserves the draft and its unreviewed basis', async () => {
  const {ui, box, page} = await reconcileDraftBasis(4, 'source-v1');
  ui.element('editorial-refresh').click();
  await settle();
  ui.request('get_editorial_queue').resolve(page(5, 'source-v2'));
  await settle();
  assert.equal(ui.element('editorial-note-0').value, draftResolution);
  assert.equal(ui.element('editorial-status-0').value, 'resolved');
  box.querySelectorAll('[data-editorial]')[0].click();
  await settle();
  assert.deepEqual(draftApprovals(ui), []);
  assert.equal(ui.element('editorial-review-0').hidden, false);
});

test('Editorial ignores a chapter preview from an obsolete review basis', async () => {
  const {ui, box, page} = await reconcileDraftBasis(4, 'source-v2');
  box.querySelectorAll('[data-inspect]')[0].click();
  await settle();
  const oldPreview = ui.request('get_editorial_queue');
  box.querySelectorAll('[data-editorial]')[1].click();
  await settle();
  ui.request('decide_editorial_item').resolve({status: 'accepted'});
  await settle();
  ui.request('get_editorial_queue').resolve(page(5, 'source-v3'));
  await settle();
  oldPreview.resolve(editorialPreview(editorialConcern('draft-item', 4, 'source-v2'), 'Obsolete source preview'));
  await settle();
  box.querySelectorAll('[data-editorial]')[0].click();
  await settle();
  assert.deepEqual(draftApprovals(ui), []);
  assert.equal(ui.element('editorial-note-0').value, draftResolution);
  assert.doesNotMatch(ui.element('editorial-prose-0').innerHTML, /Obsolete source preview/);
  assert.equal(box.querySelectorAll('[data-confirm]')[0].hidden, true);
});

for (const [label, itemChange, hash] of [
  ['another branch', {branch_id: 'branch:B'}, 'source-v2'],
  ['another project', {project_id: 'project:B'}, 'source-v2'],
  ['another item', {id: 'another-item'}, 'source-v2'],
  ['another book', {book_number: 2}, 'source-v2'],
  ['another chapter', {chapter_number: 3}, 'source-v2'],
  ['a concurrent decision', {revision: 5}, 'source-v2'],
  ['a concurrent source edit', {}, 'source-v3'],
]) {
  test('Editorial cannot confirm a preview from ' + label, async () => {
    const {ui, box} = await reconcileDraftBasis(4, 'source-v2');
    box.querySelector('[data-inspect]').click();
    await settle();
    const response = editorialConcern('draft-item', 4, hash);
    Object.assign(response.item, itemChange);
    ui.request('get_editorial_queue').resolve(editorialPreview(response, 'Prose from a different snapshot'));
    await settle();
    assert.match(ui.element('editorial-prose-0').innerHTML, /Refresh the queue/);
    assert.doesNotMatch(ui.element('editorial-prose-0').innerHTML, /different snapshot/);
    const confirm = box.querySelector('[data-confirm]');
    const save = box.querySelector('[data-editorial]');
    assert.equal(confirm.hidden, true);
    assert.equal(save.disabled, true);
    confirm.click();
    save.click();
    await settle();
    assert.deepEqual(draftApprovals(ui), []);
    assert.equal(ui.element('editorial-note-0').value, draftResolution);
    assert.equal(ui.element('editorial-status-0').value, 'resolved');
  });
}

test('Editorial confirms removed source only when the matching snapshot explicitly reports removal', async () => {
  const {ui, box} = await reconcileDraftBasis(4, null);
  const removed = editorialConcern('draft-item', 4, null);
  const inspect = box.querySelector('[data-inspect]');
  const confirm = box.querySelector('[data-confirm]');
  const save = box.querySelector('[data-editorial]');
  for (const response of [editorialPage(removed), editorialPreview({...removed, current_source_hash: undefined}, null),
    editorialPreview(removed, 'Unrelated prose')]) {
    inspect.click();
    await settle();
    ui.request('get_editorial_queue').resolve(response);
    await settle();
    assert.equal(confirm.hidden, true);
    assert.equal(save.disabled, true);
  }
  inspect.click();
  await settle();
  ui.request('get_editorial_queue').resolve(editorialPreview(removed, null));
  await settle();
  assert.match(ui.element('editorial-prose-0').innerHTML, /source chapter has been removed/);
  assert.equal(confirm.hidden, false);
  assert.equal(save.disabled, true);
  confirm.click();
  assert.deepEqual(draftApprovals(ui), []);
  save.click();
  await settle();
  assert.deepEqual(draftApprovals(ui).map(call => call.args), [{
    project_id: 'project:A', item_id: 'draft-item', expected_revision: 4,
    reviewed_source_hash: null, status: 'resolved', note: draftResolution,
  }]);
});

test('a superseded Editorial refresh cannot replace the queue ahead of the latest refresh', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  const box = ui.element('editorial-out');
  ui.request('get_editorial_queue').resolve(editorial('first', 'second'));
  await settle();
  box.querySelectorAll('[data-editorial]').forEach(button => button.click());
  await settle();
  const first = ui.request('decide_editorial_item');
  const second = ui.request('decide_editorial_item');
  first.resolve({status: 'accepted'});
  await settle();
  const staleRefresh = ui.request('get_editorial_queue');
  second.resolve({status: 'accepted'});
  await settle();
  const latestRefresh = ui.request('get_editorial_queue');
  staleRefresh.resolve(editorial('second'));
  await settle();
  latestRefresh.resolve(editorial());
  await settle();
  assert.equal(box.querySelectorAll('[data-editorial]').length, 0);
});

test('Threads discards hidden results and keeps the latest project resources', async () => {
  const ui = makeConsole();
  const readThreads = project => ['narrative-promises', 'plot-lines', 'character-arcs'].map(resource =>
    ui.request('bible://projects/project:' + project + '/' + resource));
  await settle();
  ui.switchPane('threads');
  await settle();
  const old = readThreads('A');
  ui.switchPane('series');
  old.forEach(r => r.resolve([{name: 'Hidden A thread'}]));
  await settle();
  assert.equal(ui.element('threads-out').innerHTML, '');
  ui.switchPane('threads');
  await settle();
  const a = readThreads('A');
  ui.select('threads-project', 'project:B');
  await settle();
  readThreads('B').forEach(r => r.resolve([{name: 'Current B thread'}]));
  await settle();
  a.forEach(r => r.reject(new Error('Ignore A error')));
  await settle();
  assert.match(ui.element('threads-out').innerHTML, /Current B thread/);
  assert.doesNotMatch(ui.element('threads-out').innerHTML, /Ignore A error/);
});

test('Editorial shows obsolete reader evidence while blocking another acceptance', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  const page = editorial('reader-reaction');
  const row = page.items[0];
  row.item.reader_observation = {
    scene_order: 2,
    evidence: {scene_id: 'scene:exact', text_sha256: 'digest', start_byte: 0, end_byte: 18}
  };
  row.reader_observation_current = false;
  ui.request('get_editorial_queue').resolve(page);
  await settle();

  const box = ui.element('editorial-out');
  const save = box.querySelector('[data-editorial]');
  assert.match(box.innerHTML, /Scene 2/);
  assert.match(box.innerHTML, /scene:exact/);
  assert.match(box.innerHTML, /Reread.*select a new reaction/);
  assert.equal(save.disabled, true, 'a rendered historic reaction is not approvable');
  ui.select('editorial-status-0', 'dismissed');
  assert.equal(save.disabled, false, 'historical items still support dismissal');
});

test('Editorial reveals the supporting quote only in the corresponding chapter preview', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  const page = editorial('reader-reaction');
  const row = page.items[0];
  row.item.reader_observation = {
    scene_order: 2,
    evidence: {scene_id: 'scene:exact', text_sha256: 'digest', start_byte: 0, end_byte: 18}
  };
  row.reader_observation_current = true;
  ui.request('get_editorial_queue').resolve(page);
  await settle();
  const box = ui.element('editorial-out');
  assert.doesNotMatch(box.innerHTML, /The &lt;third&gt; knock/);
  box.querySelector('[data-inspect]').click();
  await settle();
  ui.request('get_editorial_queue').resolve(editorialPage({
    ...row, chapter_preview: {markdown: 'Chapter text', observation_quote: 'The <third> knock.'},
  }));
  await settle();
  assert.match(ui.element('editorial-prose-0').innerHTML, /The &lt;third&gt; knock\./);
});

test('Editorial requires the exact supporting passage before the first acceptance', async () => {
  const ui = makeConsole();
  await settle();
  ui.switchPane('editorial');
  await settle();
  const page = editorial('reader-reaction');
  const row = page.items[0];
  row.item.reader_memory_id = 'reader:current';
  row.item.reader_observation = {
    scene_order: 2,
    evidence: {scene_id: 'scene:exact', text_sha256: 'digest', start_byte: 0, end_byte: 18}
  };
  row.reader_observation_current = true;
  ui.request('get_editorial_queue').resolve(page);
  await settle();

  const box = ui.element('editorial-out');
  const save = box.querySelector('[data-editorial]');
  const inspect = box.querySelector('[data-inspect]');
  ui.element('editorial-note-0').value = 'Preserve the knock and clarify the exit';
  assert.equal(save.disabled, true);
  ui.select('editorial-status-0', 'dismissed');
  assert.equal(save.disabled, false);
  ui.select('editorial-status-0', 'accepted');
  assert.equal(save.disabled, true);

  for (const candidate of [
    {...row, chapter_preview: {markdown: 'Chapter text'}},
    {...row, item: {...row.item, reader_memory_id: 'reader:other'},
      chapter_preview: {markdown: 'Chapter text', observation_quote: 'The third knock.'}},
    {...row, item: {...row.item, reader_observation: {...row.item.reader_observation,
      evidence: {...row.item.reader_observation.evidence, text_sha256: 'other-digest'}}},
      chapter_preview: {markdown: 'Chapter text', observation_quote: 'The third knock.'}}
  ]) {
    inspect.click();
    await settle();
    ui.request('get_editorial_queue').resolve(editorialPage(candidate));
    await settle();
    assert.equal(save.disabled, true);
  }
  inspect.click();
  await settle();
  ui.request('get_editorial_queue').resolve(editorialPage({
    ...row, chapter_preview: {markdown: 'Chapter text', observation_quote: 'The third knock.'}
  }));
  await settle();
  assert.equal(save.disabled, false);
  assert.deepEqual(ui.calls.filter(call => call.name === 'decide_editorial_item'), []);
  save.click();
  await settle();
  assert.equal(ui.calls.filter(call => call.name === 'decide_editorial_item').length, 1);
});
