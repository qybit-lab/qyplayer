import { common } from '@kit.AbilityKit';
import { fileIo as fs, fileUri, ListFileExtOptions, FileFilter, picker } from '@kit.CoreFileKit';
import { util } from '@kit.ArkTS';
import { media } from '@kit.MediaKit';
import { image } from '@kit.ImageKit';
import { effectKit } from '@kit.ArkGraphics2D';
import { Line, parseLrc } from './Lyrics';

export class Track {
  readonly uri: string;
  readonly relative: string;
  readonly title: string;
  readonly extension: string;
  lyricsUri: string = '';
  // Session-only, never overwrite the authorized LRC.
  lyricOffsetMs: number = 0;

  constructor(uri: string, relative: string) {
    this.uri = uri;
    this.relative = relative;
    const file = relative.slice(relative.lastIndexOf('/') + 1);
    this.title = file.slice(0, file.lastIndexOf('.'));
    this.extension = file.slice(file.lastIndexOf('.') + 1).toUpperCase();
  }
}

export class TrackDetails {
  title: string = '';
  artist: string = '';
  album: string = '';
  duration: number = 0;
  kbps: number = 0;
  cover?: image.PixelMap;
  accent: string = '#63BBD0';
  ambient: string = '#13232D';
  lyrics: Line[] = [];
  /** The LRC text as read, for the system media controls (lock screen). */
  lyricText: string = '';

  constructor(track: Track) {
    this.title = track.title;
  }
}

export class Library {
  title: string = '';
  tracks: Track[] = [];
  /** The authorized folder URI, or '' for individually chosen files. */
  root: string = '';
}

function nameOf(uri: string): string {
  const end = uri.replace(/\/+$/, '').split('/').pop() ?? '';
  try {
    return decodeURIComponent(end);
  } catch (_) {
    return end;
  }
}

function childUri(root: string, relative: string): string {
  const suffix = relative.split('/').map((part: string) => encodeURIComponent(part)).join('/');
  return root.replace(/\/+$/, '') + '/' + suffix;
}

function audio(name: string): boolean {
  return /\.(flac|mp3|wav|wave)$/i.test(name);
}

class MusicFilter implements FileFilter {
  filter(name: string): boolean {
    return /\.(flac|mp3|wav|wave|lrc)$/i.test(name);
  }
}

export async function chooseFolder(context: common.UIAbilityContext): Promise<Library | undefined> {
  const view = new picker.DocumentViewPicker(context);
  const options = new picker.DocumentSelectOptions();
  options.selectMode = picker.DocumentSelectMode.FOLDER;
  options.maxSelectNumber = 1;
  const selection = await view.select(options);
  if (selection.length === 0) {
    return undefined;
  }
  return scanFolder(selection[0]);
}

const collator: Intl.Collator = new Intl.Collator('zh-Hans-CN', { numeric: true });

/** Lists the music under an authorized folder URI (also used after a restart). */
export async function scanFolder(uri: string): Promise<Library> {
  const optionsList: ListFileExtOptions = { recursion: true, fileFilter: new MusicFilter() };
  let files: string[];
  try {
    const path = new fileUri.FileUri(uri).path;
    files = await fs.listFileExt(path, optionsList);
  } catch (_) {
    try {
      try {
        files = await fs.listFile(uri, { recursion: true });
      } catch (_) {
        files = await fs.listFile(new fileUri.FileUri(uri).path, { recursion: true });
      }
    } catch (_) {
      throw new Error('无法列出该目录，请改用“选择文件”');
    }
  }
  const library = new Library();
  library.title = nameOf(uri) || '音乐目录';
  library.root = uri;
  const lyrics = new Map<string, string>();
  for (const item of files) {
    const relative = item.replace(/^\/+/, '');
    if (relative.split('/').some((part: string) => part === '.' || part === '..' || part === '')) {
      continue;
    }
    const file = childUri(uri, relative);
    if (/\.lrc$/i.test(relative)) {
      lyrics.set(relative.slice(0, -4), file);
    } else if (audio(relative)) {
      library.tracks.push(new Track(file, relative));
    }
  }
  for (const track of library.tracks) {
    track.lyricsUri = lyrics.get(track.relative.slice(0, track.relative.lastIndexOf('.'))) ?? '';
  }
  library.tracks.sort((a: Track, b: Track) => collator.compare(a.relative, b.relative));
  return library;
}

export async function chooseFiles(context: common.UIAbilityContext): Promise<Library | undefined> {
  const options = new picker.DocumentSelectOptions();
  options.maxSelectNumber = 500;
  options.fileSuffixFilters = ['音乐与歌词|.flac,.wav,.wave,.mp3,.lrc'];
  const uris = await new picker.DocumentViewPicker(context).select(options);
  if (uris.length === 0) {
    return undefined;
  }
  const library = new Library();
  library.title = '所选文件';
  const lyrics = new Map<string, string>();
  for (const uri of uris) {
    if (/\.lrc$/i.test(nameOf(uri))) {
      lyrics.set(uri.slice(0, -4), uri);
    }
  }
  for (const uri of uris) {
    const name = nameOf(uri);
    if (audio(name)) {
      const track = new Track(uri, name);
      track.lyricsUri = lyrics.get(uri.slice(0, uri.lastIndexOf('.'))) ?? '';
      library.tracks.push(track);
    }
  }
  library.tracks.sort((a: Track, b: Track) => collator.compare(a.title, b.title));
  return library;
}

function tinted(color: effectKit.Color, blend: number, base: number): string {
  const red = Math.round(base * (1 - blend) + color.red * blend).toString(16).padStart(2, '0');
  const green = Math.round(base * (1 - blend) + color.green * blend).toString(16).padStart(2, '0');
  const blue = Math.round(base * (1 - blend) + color.blue * blend).toString(16).padStart(2, '0');
  return '#' + red + green + blue;
}

export async function readDetails(track: Track): Promise<TrackDetails> {
  const details = new TrackDetails(track);
  if (track.lyricsUri.length > 0) {
    try {
      // The picker grants a URI. readText expects a sandbox path, so read via the authorized fd.
      const lyrics = await fs.open(track.lyricsUri, fs.OpenMode.READ_ONLY);
      try {
        const size = (await fs.stat(lyrics.fd)).size;
        if (size > 0 && size <= 1024 * 1024) {
          const bytes = new ArrayBuffer(size);
          const count = await fs.read(lyrics.fd, bytes);
          details.lyricText = util.TextDecoder.create('utf-8').decodeToString(new Uint8Array(bytes, 0, count));
          details.lyrics = parseLrc(details.lyricText);
        }
      } finally {
        await fs.close(lyrics);
      }
    } catch (_) {
      // Missing or revoked lyric access leaves the audio playable.
    }
  }
  let file: fs.File | undefined;
  let extractor: media.AVMetadataExtractor | undefined;
  try {
    if (canIUse('SystemCapability.Multimedia.Media.Core')) {
      if (canIUse('SystemCapability.Multimedia.Media.AVMetadataExtractor')) {
        extractor = await media.createAVMetadataExtractor();
      }
    }
    if (extractor === undefined) {
      return details;
    }
    file = await fs.open(track.uri, fs.OpenMode.READ_ONLY);
    const stat = await fs.stat(file.fd);
    extractor.fdSrc = { fd: file.fd, offset: 0, length: stat.size };
    const metadata = await extractor.fetchMetadata();
    details.title = metadata.title || track.title;
    details.artist = metadata.artist || metadata.albumArtist || '';
    details.album = metadata.album || '';
    const duration = Number(metadata.duration ?? 0);
    details.duration = Number.isFinite(duration) && duration > 0 ? duration : 0;
    if (details.duration > 0) {
      details.kbps = Math.round(stat.size * 8 / details.duration);
    }
    try {
      details.cover = await extractor.fetchAlbumCover();
      if (details.cover !== undefined) {
        const color = await (await effectKit.createColorPicker(details.cover)).getMainColor();
        // The accent stays the app's 霁青; the cover only tints the backdrop.
        details.ambient = tinted(color, 0.30, 18);
      }
    } catch (_) {
      // The cover is optional.
    }
  } catch (_) {
    // Metadata is separate from playback. Rust still opens and decodes the file.
  } finally {
    try {
      await extractor?.release();
    } catch (_) {
      // A rejected metadata cleanup should not lose the already loaded lyrics.
    }
    try {
      if (file !== undefined) {
        await fs.close(file);
      }
    } catch (_) {
      // A revoked URI may already have been closed.
    }
  }
  return details;
}
