import { common } from '@kit.AbilityKit';
import { fileIo as fs, fileShare } from '@kit.CoreFileKit';
import { util } from '@kit.ArkTS';
import { Library, Track } from './Library';

// What the app remembers between runs: the chosen library (as a list, so the
// first screen needs no rescan) and where playback stopped. Both are files in
// the app's own storage. Access to the music itself needs the system's
// persistent URI grant; without it the user is asked to choose again.

class SavedTrack {
  uri: string = '';
  relative: string = '';
  lyrics: string = '';
}

class SavedLibrary {
  version: number = 1;
  title: string = '';
  root: string = '';
  persisted: boolean = false;
  tracks: SavedTrack[] = [];
}

export class SavedPlace {
  uri: string = '';
  positionMs: number = 0;
  rate: number = 0;
  mode: number = 0;
}

export class RestoredLibrary {
  library: Library = new Library();
  /** False if the system did not keep access: the list is shown, but must be chosen again. */
  usable: boolean = false;
}

const READ: number = fileShare.OperationMode.READ_MODE;

function policies(library: Library): fileShare.PolicyInfo[] {
  if (library.root.length > 0) {
    return [{ uri: library.root, operationMode: READ }];
  }
  const list: fileShare.PolicyInfo[] = [];
  for (const track of library.tracks) {
    list.push({ uri: track.uri, operationMode: READ });
    if (track.lyricsUri.length > 0) {
      list.push({ uri: track.lyricsUri, operationMode: READ });
    }
  }
  return list;
}

async function writeText(path: string, text: string): Promise<void> {
  // Write a sibling and rename, so a crash never leaves half a file.
  const temp = path + '.tmp';
  const file = await fs.open(temp, fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC);
  try {
    await fs.write(file.fd, text);
  } finally {
    await fs.close(file);
  }
  await fs.rename(temp, path);
}

async function readText(path: string): Promise<string | undefined> {
  try {
    if (!(await fs.access(path))) {
      return undefined;
    }
    const file = await fs.open(path, fs.OpenMode.READ_ONLY);
    try {
      const size = (await fs.stat(file.fd)).size;
      if (size <= 0 || size > 64 * 1024 * 1024) {
        return undefined;
      }
      const bytes = new ArrayBuffer(size);
      const count = await fs.read(file.fd, bytes);
      return util.TextDecoder.create('utf-8').decodeToString(new Uint8Array(bytes, 0, count));
    } finally {
      await fs.close(file);
    }
  } catch (_) {
    return undefined;
  }
}

function text(value: Object | undefined | null): string {
  return typeof value === 'string' ? value : '';
}

class Store {
  private dir: string = '';

  init(context: common.UIAbilityContext): void {
    this.dir = context.filesDir;
  }

  private path(name: string): string {
    return this.dir + '/' + name;
  }

  /** Remember a newly chosen library; ask the system to keep the access grant. */
  async saveLibrary(library: Library, grant: boolean): Promise<boolean> {
    if (this.dir.length === 0) {
      return false;
    }
    let persisted = false;
    if (grant) {
      try {
        await fileShare.persistPermission(policies(library));
        persisted = true;
      } catch (_) {
        // Not available on this device or refused: the library lasts this run only.
      }
    } else {
      const old = await this.readLibrary();
      persisted = old?.persisted === true && old.root === library.root;
    }
    const saved = new SavedLibrary();
    saved.title = library.title;
    saved.root = library.root;
    saved.persisted = persisted;
    saved.tracks = library.tracks.map((track: Track): SavedTrack => {
      const item = new SavedTrack();
      item.uri = track.uri;
      item.relative = track.relative;
      item.lyrics = track.lyricsUri;
      return item;
    });
    try {
      await writeText(this.path('library.json'), JSON.stringify(saved));
    } catch (_) {
      return false;
    }
    return persisted;
  }

  private async readLibrary(): Promise<SavedLibrary | undefined> {
    const raw = await readText(this.path('library.json'));
    if (raw === undefined) {
      return undefined;
    }
    try {
      const parsed = JSON.parse(raw) as SavedLibrary;
      if (parsed.version !== 1 || !Array.isArray(parsed.tracks)) {
        return undefined;
      }
      return parsed;
    } catch (_) {
      return undefined;
    }
  }

  /** The library chosen last time, with access re-enabled if the system kept it. */
  async restoreLibrary(): Promise<RestoredLibrary | undefined> {
    const saved = await this.readLibrary();
    if (saved === undefined) {
      return undefined;
    }
    const restored = new RestoredLibrary();
    const library = restored.library;
    library.title = text(saved.title);
    library.root = text(saved.root);
    for (const item of saved.tracks) {
      const uri = text(item.uri);
      const relative = text(item.relative);
      if (uri.length > 0 && relative.length > 0) {
        const track = new Track(uri, relative);
        track.lyricsUri = text(item.lyrics);
        library.tracks.push(track);
      }
    }
    if (saved.persisted === true) {
      try {
        await fileShare.activatePermission(policies(library));
        restored.usable = true;
      } catch (_) {
        restored.usable = false;
      }
    }
    return restored;
  }

  // Serialize periodic, background and exit saves using the same temp file.
  private writes: Promise<void> = Promise.resolve();

  savePlace(place: SavedPlace): Promise<void> {
    if (this.dir.length === 0) {
      return this.writes;
    }
    const path = this.path('place.json');
    const json = JSON.stringify(place);
    this.writes = this.writes.then(() => writeText(path, json)).catch(() => {
      // A failed write must not block future saves.
    });
    return this.writes;
  }

  async loadPlace(): Promise<SavedPlace | undefined> {
    await this.writes;
    const raw = await readText(this.path('place.json'));
    if (raw === undefined) {
      return undefined;
    }
    try {
      const parsed = JSON.parse(raw) as SavedPlace;
      const place = new SavedPlace();
      place.uri = text(parsed.uri);
      place.positionMs = typeof parsed.positionMs === 'number' && parsed.positionMs > 0 ? parsed.positionMs : 0;
      place.rate = typeof parsed.rate === 'number' && parsed.rate > 0 ? parsed.rate : 0;
      place.mode = typeof parsed.mode === 'number' ? parsed.mode : 0;
      return place.uri.length > 0 ? place : undefined;
    } catch (_) {
      return undefined;
    }
  }
}

export const store: Store = new Store();
