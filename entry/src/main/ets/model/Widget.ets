import { formProvider } from '@kit.FormKit';
import { image } from '@kit.ImageKit';
import { fileIo as fs } from '@kit.CoreFileKit';
import { bindingFor, CardState, closeFd, readForms, writeCard } from './Card';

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

  show(title: string, artist: string, playing: boolean, cover?: image.PixelMap): void {
    const key = title + '\n' + artist + '\n' + playing;
    if (this.dir.length === 0 || (key === this.key && cover === this.cover)) {
      return;
    }
    this.key = key;
    const coverChanged = cover !== this.cover;
    this.cover = cover;
    // Serialize updates so an older cover never lands after a newer one.
    this.busy = this.busy.then(() => this.push(title, artist, playing, coverChanged ? cover : undefined, coverChanged));
  }

  private async push(title: string, artist: string, playing: boolean,
    cover: image.PixelMap | undefined, coverChanged: boolean): Promise<void> {
    if (coverChanged) {
      this.coverName = cover !== undefined ? await this.saveCover(cover) : '';
    }
    const state = new CardState();
    state.title = title || 'qyplayer';
    state.artist = artist;
    state.playing = playing;
    state.cover = this.coverName;
    writeCard(this.dir, state);
    for (const id of readForms(this.dir)) {
      const binding = bindingFor(this.dir, state);
      try {
        await formProvider.updateForm(id, binding.data);
      } catch (_) {
        // A card removed while the app was not running: nothing to update.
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
