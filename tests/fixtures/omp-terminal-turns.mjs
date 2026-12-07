// Opt-in window fixture: bun --prefer-offline tests/fixtures/omp-terminal-turns.mjs [--fullscreen]
// Uses only the pinned OMP TUI (no agent, settings, credentials or model). Warm Bun's package
// cache before testing offline. Enter submits the editor; Ctrl+C quits. Nothing drives a resize.
// PHOENIX_OMP_FRAMES=<jsonl> records expected frame checkpoints outside the terminal.
// PI_TUI_WRITE_LOG=<file> records the real driver's bytes *before* ConPTY translates them.
import { appendFileSync } from 'node:fs';
import { stripVTControlCharacters } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { createSurface, jsx, settle, signal, startHost } from '@oh-my-pi/pi-tui@19.4.7';
import { currentTheme } from '@oh-my-pi/pi-tui@19.4.7/theme/runtime';

const fullscreen = process.argv.includes('--fullscreen');
const transcript = signal([]);
const preview = signal('LOCAL TWO-TURN FIXTURE');
const footer = signal('READY FIRST');
const draft = signal('');
const cursor = signal(0);
let turn = 0;
let streaming = false;
let stopped = false;

const input = jsx('input', {
  text: draft, cursor, prompt: '> ', sendable: false,
  onEdit(edit) {
    draft.set(draft().slice(0, edit.from) + edit.text + draft().slice(edit.to));
    cursor.set(edit.cursor);
  },
});
const surface = createSurface(() => ({
  main: transcript,
  dock: [jsx('text', { text: preview }), input, jsx('text', { text: footer })],
}));
surface.focus(input);

async function submit() {
  if (streaming || turn === 2) return;
  streaming = true;
  const tag = ++turn === 1 ? 'OLD' : 'NEW';
  host.scroll('end');
  const prompt = jsx('text', { text: `${tag} SUBMIT ${draft()}` });
  const body = signal('');
  const answer = jsx('md', { text: body, stream: true });
  settle(prompt);
  transcript.set([...transcript(), prompt, answer]);
  draft.set('');
  cursor.set(0);
  preview.set(`${tag} PREVIEW streaming`);
  footer.set(`${tag} FOOTER STREAM`);

  // Distinct closed Markdown paragraphs have stable heads. Push more than a screen of
  // them through the real backend, in batches so paints occur both before and after overflow.
  const count = host.driver.rows + 8;
  const batch = Math.ceil(count / 6);
  const lines = [];
  for (let n = 1; n <= count; n++) {
    lines.push(`${tag} ROW ${String(n).padStart(3, '0')}`);
    if (n % batch !== 0 && n !== count) continue;
    body.set(lines.join('\n\n'));
    await delay(60);
    if (stopped) return;
  }
  settle(answer);
  preview.set(tag === 'OLD' ? 'OLD PREVIEW\nOLD PREVIEW detail\nOLD PREVIEW tail' : 'NEW PREVIEW');
  footer.set(`${tag} FOOTER DONE`);
  streaming = false;
}

const host = await startHost({
  surface, theme: currentTheme, native: false, screen: () => fullscreen ? 'fullscreen' : 'inline',
  clear: !fullscreen, driver: { resizeScrollback: 'rebuild' },
  intercept(event) {
    if (event.type !== 'key' || event.key.kind === 'release') return false;
    if (event.key.id === 'ctrl+c') {
      stopped = true;
      void host.stop();
      return true;
    }
    if (event.key.id !== 'enter') return false;
    void submit();
    return true;
  },
});

const trace = process.env.PHOENIX_OMP_FRAMES;
if (trace) {
  let previous;
  host.onFrame(frame => {
    const phase = footer();
    if (phase === previous) return;
    const viewport = frame.viewport.map(stripVTControlCharacters);
    if (!viewport.some(line => line.includes(phase))) return;
    previous = phase;
    appendFileSync(trace, JSON.stringify({ phase, columns: frame.columns, rows: frame.rows,
      alt: frame.alt, sync: host.driver.capabilities.synchronizedOutput, cursor: frame.cursor, viewport }) + '\n');
  });
  host.requestFrame();
}
