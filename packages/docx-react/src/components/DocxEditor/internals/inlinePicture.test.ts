import { expect, test } from 'bun:test';
import { inlinePictureSize } from './inlinePicture';

function png(unit = 1) {
  const header = new DataView(new ArrayBuffer(29));
  header.setUint32(0, 0x89504e47);
  header.setUint32(4, 0x0d0a1a0a);
  header.setUint32(8, 9);
  header.setUint32(12, 0x70485973);
  header.setUint32(16, 11811);
  header.setUint32(20, 11811);
  header.setUint8(24, unit);
  return header;
}

test('PNG uses stated physical size before column scaling, ignoring unitless density', () => {
  expect(inlinePictureSize(png(), 600, 300)).toEqual({ width: 192, height: 96 });
  expect(inlinePictureSize(png(), 600, 300, 81)).toEqual({ width: 81, height: 40.5 });
  expect(inlinePictureSize(png(0), 600, 300)).toEqual({ width: 600, height: 300 });
  expect(inlinePictureSize(png(0), 1200, 600, 850)).toEqual({ width: 850, height: 425 });
});

test('BMP and JPEG densities preserve independent axis resolutions', () => {
  const bmp = new DataView(new ArrayBuffer(54));
  bmp.setUint16(0, 0x424d);
  bmp.setUint32(14, 40, true);
  bmp.setInt32(38, 11811, true);
  bmp.setInt32(42, 5906, true);
  expect(inlinePictureSize(bmp, 600, 300)).toEqual({ width: 192, height: 192 });
  const jfif = new DataView(new ArrayBuffer(20));
  jfif.setUint32(0, 0xffd8ffe0);
  jfif.setUint16(4, 16);
  jfif.setUint32(6, 0x4a464946);
  jfif.setUint8(13, 2);
  jfif.setUint16(14, 100);
  jfif.setUint16(16, 50);
  expect(inlinePictureSize(jfif, 508, 254)).toEqual({ width: 192, height: 192 });
});

test('EXIF resolution for an orientation-corrected JPEG follows the decoded axes', () => {
  for (const le of [false, true]) {
    const data = new DataView(new ArrayBuffer(86));
    data.setUint32(0, 0xffd8ffe1);
    data.setUint16(4, 82);
    data.setUint32(6, 0x45786966);
    const tiff = new DataView(data.buffer, 12);
    tiff.setUint16(0, le ? 0x4949 : 0x4d4d);
    tiff.setUint16(2, 42, le);
    tiff.setUint32(4, 8, le);
    tiff.setUint16(8, 3, le);
    for (const [i, tag] of [282, 283, 274].entries()) {
      const offset = 10 + i * 12;
      tiff.setUint16(offset, tag, le);
      tiff.setUint16(offset + 2, i === 2 ? 3 : 5, le);
      tiff.setUint32(offset + 4, 1, le);
      if (i === 2) tiff.setUint16(offset + 8, 6, le);
      else tiff.setUint32(offset + 8, 50 + i * 8, le);
    }
    tiff.setUint32(50, 300, le);
    tiff.setUint32(54, 1, le);
    tiff.setUint32(58, 150, le);
    tiff.setUint32(62, 1, le);
    expect(inlinePictureSize(data, 300, 600)).toEqual({ width: 192, height: 192 });
    tiff.setUint32(54, 0, le);
    expect(inlinePictureSize(data, 300, 600)).toEqual({ width: 300, height: 600 });
  }
});

test('truncated, zero and invalid headers keep the pixel fallback', () => {
  const data = png();
  for (let i = 0; i < data.byteLength; ++i) {
    expect(inlinePictureSize(new DataView(data.buffer, 0, i), 400, 20)).toEqual({ width: 400, height: 20 });
  }
  data.setUint32(16, 0);
  expect(inlinePictureSize(data, 400, 20)).toEqual({ width: 400, height: 20 });
  data.setUint32(8, 0xffffffff);
  expect(inlinePictureSize(data, 400, 20)).toEqual({ width: 400, height: 20 });
});
