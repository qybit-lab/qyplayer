import { formBindingData } from '@kit.FormKit';
import { fileIo as fs } from '@kit.CoreFileKit';

// Shared by the app and the widget process (EntryFormAbility runs in its own
// process). Both read and write small files in the app's files directory; no
// native code here.

export class CardState {
  title: string = 'qyplayer';
  artist: string = '选一首歌开始';
  playing: boolean = false;
  /** Cover image file name in the files directory, or ''. */
  cover: string = '';
  /** Colours taken from the cover. */
  accent: string = '#F5C793';
  ambient: string = '#27262C';
  /** The lyric line being sung and the next one, '' without lyrics. */
  line: string = '';
  next: string = '';
}

const COLOR: RegExp = /^#[0-9A-Fa-f]{6}$/;

const CARD: string = '/card.json';
const FORMS: string = '/forms.json';

function readJson(path: string): string | undefined {
  try {
    return fs.accessSync(path) ? fs.readTextSync(path) : undefined;
  } catch (_) {
    return undefined;
  }
}

function writeJson(path: string, text: string): void {
  try {
    const file = fs.openSync(path + '.tmp', fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC);
    try {
      fs.writeSync(file.fd, text);
    } finally {
      fs.closeSync(file);
    }
    fs.renameSync(path + '.tmp', path);
  } catch (_) {
    // A card that shows the previous song is harmless.
  }
}

export function readCard(dir: string): CardState {
  const state = new CardState();
  const raw = readJson(dir + CARD);
  if (raw === undefined) {
    return state;
  }
  try {
    const saved = JSON.parse(raw) as CardState;
    if (typeof saved.title === 'string' && saved.title.length > 0) { state.title = saved.title; }
    if (typeof saved.artist === 'string') { state.artist = saved.artist; }
    state.playing = saved.playing === true;
    if (typeof saved.cover === 'string' && /^card-cover-[0-9]\.jpg$/.test(saved.cover)) { state.cover = saved.cover; }
    if (typeof saved.accent === 'string' && COLOR.test(saved.accent)) { state.accent = saved.accent; }
    if (typeof saved.ambient === 'string' && COLOR.test(saved.ambient)) { state.ambient = saved.ambient; }
    if (typeof saved.line === 'string') { state.line = saved.line; }
    if (typeof saved.next === 'string') { state.next = saved.next; }
  } catch (_) {
    // Fall back to the default card.
  }
  return state;
}

export function writeCard(dir: string, state: CardState): void {
  writeJson(dir + CARD, JSON.stringify(state));
}

export function readForms(dir: string): string[] {
  const raw = readJson(dir + FORMS);
  if (raw === undefined) {
    return [];
  }
  try {
    const ids = JSON.parse(raw) as string[];
    return Array.isArray(ids) ? ids.filter((id: string) => typeof id === 'string' && id.length > 0) : [];
  } catch (_) {
    return [];
  }
}

export function addForm(dir: string, id: string): void {
  const ids = readForms(dir).filter((old: string) => old !== id);
  ids.push(id);
  writeJson(dir + FORMS, JSON.stringify(ids));
}

export function removeForm(dir: string, id: string): void {
  writeJson(dir + FORMS, JSON.stringify(readForms(dir).filter((old: string) => old !== id)));
}

export class CardBinding {
  data: formBindingData.FormBindingData;
  /** The cover's file descriptor passed to the system, -1 if none; close it after the update. */
  fd: number = -1;

  constructor(data: formBindingData.FormBindingData, fd: number) {
    this.data = data;
    this.fd = fd;
  }
}

/** The card's data; the cover goes as an image fd under its file name. */
export function bindingFor(dir: string, state: CardState): CardBinding {
  const images: Record<string, number> = {};
  let fd = -1;
  if (state.cover.length > 0) {
    try {
      fd = fs.openSync(dir + '/' + state.cover, fs.OpenMode.READ_ONLY).fd;
      images[state.cover] = fd;
    } catch (_) {
      fd = -1;
    }
  }
  const data: Record<string, Object> = {
    'title': state.title,
    'artist': state.artist,
    'playing': state.playing,
    'coverName': fd >= 0 ? state.cover : '',
    'accent': state.accent,
    'ambient': state.ambient,
    'line': state.line,
    'next': state.next,
    'formImages': images
  };
  return new CardBinding(formBindingData.createFormBindingData(data), fd);
}

export function closeFd(fd: number): void {
  if (fd >= 0) {
    try {
      fs.closeSync(fd);
    } catch (_) {
      // Already closed by the system.
    }
  }
}
