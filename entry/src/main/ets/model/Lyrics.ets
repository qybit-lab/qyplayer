export class Line {
  readonly time: number;
  readonly text: string;

  constructor(time: number, text: string) {
    this.time = time;
    this.text = text;
  }
}

// [offset:N] follows the common LRC convention: a positive value makes the
// lyrics appear sooner, so it is subtracted from every timestamp.
export function parseLrc(contents: string): Line[] {
  const lines: Line[] = [];
  const offsetTag = /\[offset\s*:\s*([+-]?\d+)\s*\]/i.exec(contents);
  const offset = offsetTag === null ? 0 : Number(offsetTag[1]);
  if (!Number.isSafeInteger(offset)) {
    return lines;
  }
  for (const row of contents.replace(/^\uFEFF/, '').split(/\r\n|\n|\r/)) {
    const tags = /\[(\d{1,5}):([0-5]\d)(?:[.:](\d{1,3}))?\]/g;
    // A timestamp without text marks a pause, e.g. an instrumental break;
    // keep it so that the previous line stops being highlighted.
    const text = row.replace(tags, '').trim();
    let tag = tags.exec(row);
    while (tag !== null) {
      const fraction = tag[3] ?? '';
      const time = (Number(tag[1]) * 60 + Number(tag[2])) * 1000 + Number(fraction.padEnd(3, '0')) - offset;
      if (Number.isSafeInteger(time)) {
        lines.push(new Line(Math.max(0, time), text));
      }
      tag = tags.exec(row);
    }
  }
  lines.sort((a: Line, b: Line) => a.time - b.time);
  const merged: Line[] = [];
  for (const line of lines) {
    const previous = merged[merged.length - 1];
    if (previous !== undefined && previous.time === line.time) {
      if (!line.text) {
        continue;
      }
      if (!previous.text) {
        merged[merged.length - 1] = line;
      } else if (previous.text !== line.text) {
        merged[merged.length - 1] = new Line(line.time, previous.text + '\n' + line.text);
      }
    } else {
      merged.push(line);
    }
  }
  return merged;
}

export function linePosition(line: Line, offset: number, duration: number): number {
  const time = Math.max(0, line.time + offset);
  return duration > 0 ? Math.min(time, duration) : time;
}

export function currentLine(lines: Line[], time: number, offset: number = 0): number {
  let lo: number = 0;
  let hi: number = lines.length;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (lines[mid].time + offset <= time) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo - 1;
}
