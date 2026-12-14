import { formProvider } from '@kit.FormKit';
import { image } from '@kit.ImageKit';
import { fileIo as fs } from '@kit.CoreFileKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { bindingFor, CardState, closeFd, readForms, writeCard } from './Card';
import { TrackDetails } from './Library';

// Pushes the current song to the home screen cards when it changes. Only the
// song and play state, not the position: cards are not meant for per-second
// updates.
class Widget {
  private dir: string = '';
  private key: string = '';
  private cover?: image.PixelMap;
  private coverName: string = '';
  private flip: number = 0;
  private busy: Promise<void> = Promise.resolve();

  init(dir: string): void {
    this.dir = dir;
  }

  private updated: number = 0;
  private failed: number = 0;
  private lastError: string = '';
  private forms: number = 0;

  /** For the diagnostics export. */
  report(): string {
    return '已添加 ' + this.forms + ' 张 · 更新成功 ' + this.updated + ' · 失败 ' + this.failed +
      (this.lastError ? ' · 最近错误 ' + this.lastError : '');
  }

  show(details: TrackDetails, playing: boolean, line: string, next: string): void {
    const state = new CardState();
    state.title = details.title || 'qyplayer';
    state.artist = details.artist || details.album;
    state.playing = playing;
    state.accent = details.accent;
    state.ambient = details.ambient;
    state.line = line;
    state.next = next;
    const key = JSON.stringify(state);
    const cover = details.cover;
    if (this.dir.length === 0 || (key === this.key && cover === this.cover)) {
      return;
    }
    this.key = key;
    const coverChanged = cover !== this.cover;
    this.cover = cover;
    // Serialize updates so an older cover never lands after a newer one.
    this.busy = this.busy.then(() => this.push(state, coverChanged ? cover : undefined, coverChanged));
  }

  private async push(state: CardState, cover: image.PixelMap | undefined, coverChanged: boolean): Promise<void> {
    if (coverChanged) {
      this.coverName = cover !== undefined ? await this.saveCover(cover) : '';
    }
    state.cover = this.coverName;
    writeCard(this.dir, state);
    const ids = readForms(this.dir);
    this.forms = ids.length;
    for (const id of ids) {
      const binding = bindingFor(this.dir, state);
      try {
        await formProvider.updateForm(id, binding.data);
        this.updated++;
      } catch (error) {
        // Also a card removed while the app was not running.
        this.failed++;
        const code = (error as BusinessError).code;
        this.lastError = code !== undefined ? String(code) : (error as Error).message;
      } finally {
        closeFd(binding.fd);
      }
    }
  }

  // Alternate two names so the card sees a new image name for a new cover.
  private async saveCover(cover: image.PixelMap): Promise<string> {
    try {
      const packer = image.createImagePacker();
      try {
        const data = await packer.packToData(cover, { format: 'image/jpeg', quality: 85 });
        this.flip = 1 - this.flip;
        const name = 'card-cover-' + this.flip + '.jpg';
        const file = await fs.open(this.dir + '/' + name, fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC);
        try {
          await fs.write(file.fd, data);
        } finally {
          await fs.close(file);
        }
        return name;
      } finally {
        await packer.release();
      }
    } catch (_) {
      return '';
    }
  }
}

export const widget: Widget = new Widget();
