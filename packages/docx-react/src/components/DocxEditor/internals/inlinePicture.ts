const BASE_DPI = 96;
const MAX_HEADER_BYTES = 96 * 1024;

type Dpi = { x: number; y: number };

function density(x: number, y: number, unit: number): Dpi | undefined {
  if (!(x > 0 && y > 0 && Number.isFinite(x) && Number.isFinite(y))) return;
  const convert = (value: number) => {
    const dpi = value * unit;
    // Metric densities encode whole pixels per metre, rounding the original DPI.
    const nearest = Math.round(dpi);
    return unit === 0.0254 && nearest > 0 && Math.abs(dpi - nearest) <= unit / 2 ? nearest : dpi;
  };
  return { x: convert(x), y: convert(y) };
}

function exif(view: DataView): { dpi?: Dpi; rotated: boolean } | undefined {
  if (view.byteLength < 8) return;
  const le = view.getUint16(0) === 0x4949;
  if ((!le && view.getUint16(0) !== 0x4d4d) || view.getUint16(2, le) !== 42) return;
  const dir = view.getUint32(4, le);
  if (dir + 2 > view.byteLength) return;
  const count = view.getUint16(dir, le);
  if (dir + 2 + 12 * count > view.byteLength) return;
  let x = 0, y = 0, unit = 2, rotated = false;
  for (let i = 0; i < count; i++) {
    const pos = dir + 2 + i * 12;
    if (view.getUint32(pos + 4, le) !== 1) continue;
    const tag = view.getUint16(pos, le);
    const type = view.getUint16(pos + 2, le);
    if ((tag === 282 || tag === 283) && type === 5) {
      const offset = view.getUint32(pos + 8, le);
      if (offset + 8 > view.byteLength) continue;
      const value = view.getUint32(offset, le) / view.getUint32(offset + 4, le);
      if (tag === 282) x = value;
      else y = value;
    } else if (tag === 296 && type === 3) {
      unit = view.getUint16(pos + 8, le);
    } else if (tag === 274 && type === 3) {
      const orientation = view.getUint16(pos + 8, le);
      rotated = orientation >= 5 && orientation <= 8;
    }
  }
  return { dpi: unit === 2 || unit === 3 ? density(x, y, unit === 2 ? 1 : 2.54) : undefined, rotated };
}

function fileDpi(view: DataView): Dpi | undefined {
  const n = view.byteLength;
  if (n < 8) return;
  if (view.getUint32(0) === 0x89504e47 && view.getUint32(4) === 0x0d0a1a0a) {
    for (let i = 8; i + 12 <= n;) {
      const size = view.getUint32(i);
      const kind = view.getUint32(i + 4);
      if (i + size + 12 > n || kind === 0x49444154 || kind === 0x49454e44) break;
      if (kind === 0x70485973 && size === 9 && view.getUint8(i + 16) === 1) {
        return density(view.getUint32(i + 8), view.getUint32(i + 12), 0.0254);
      }
      i += 12 + size;
    }
  } else if (view.getUint16(0) === 0xffd8) {
    let jfif: Dpi | undefined;
    let metadata: ReturnType<typeof exif>;
    for (let i = 2; i + 4 <= n && view.getUint8(i) === 0xff;) {
      const code = view.getUint8(i + 1);
      if (code === 0xff) { i++; continue; }
      const length = view.getUint16(i + 2);
      if (code === 0xda || code === 0xd9 || length < 2 || i + 2 + length > n) break;
      if (code === 0xe0 && length >= 16 && view.getUint32(i + 4) === 0x4a464946 && !view.getUint8(i + 8)) {
        const u = view.getUint8(i + 11);
        if (u === 1 || u === 2) jfif = density(view.getUint16(i + 12), view.getUint16(i + 14), u === 1 ? 1 : 2.54);
      }
      if (code === 0xe1 && length >= 16 && view.getUint32(i + 4) === 0x45786966 && view.getUint16(i + 8) === 0) {
        metadata = exif(new DataView(view.buffer, view.byteOffset + i + 10, length - 8));
      }
      i += length + 2;
    }
    const dpi = jfif ?? metadata?.dpi;
    return dpi && metadata?.rotated ? { x: dpi.y, y: dpi.x } : dpi;
  } else if (view.getUint16(0) === 0x424d && n >= 54 && view.getUint32(14, true) >= 40) {
    return density(view.getInt32(38, true), view.getInt32(42, true), 0.0254);
  }
}

export function inlinePictureSize(header: DataView, width: number, height: number, maxWidth = 612) {
  const dpi = fileDpi(header);
  if (dpi) {
    width *= BASE_DPI / dpi.x;
    height *= BASE_DPI / dpi.y;
  }
  if (width > maxWidth && maxWidth > 0) {
    height *= maxWidth / width;
    width = maxWidth;
  }
  return { width, height };
}

export function readInlinePicture(file: File, maxWidth?: number) {
  return new Promise<Readonly<Record<string, unknown>>>((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error('Failed to read image'));
    reader.onload = () => {
      const src = reader.result;
      if (typeof src !== 'string') return reject(new Error('Failed to read image'));
      const image = new Image();
      image.onerror = () => reject(new Error('Failed to decode image'));
      image.onload = () => {
        try {
          const start = src.indexOf(',') + 1;
          const prefix = atob(src.slice(start, start + MAX_HEADER_BYTES * 4 / 3));
          const bytes = new Uint8Array(prefix.length);
          for (let i = 0; i < bytes.length; ++i) bytes[i] = prefix.charCodeAt(i);
          const header = new DataView(bytes.buffer);
          const size = inlinePictureSize(header, image.naturalWidth, image.naturalHeight, maxWidth);
          resolve({ src, alt: file.name, ...size, wrapType: 'inline', displayMode: 'inline',
            distTop: 0, distBottom: 0, distLeft: 0, distRight: 0 });
        } catch (error) { reject(error); }
      };
      image.src = src;
    };
    reader.readAsDataURL(file);
  });
}
