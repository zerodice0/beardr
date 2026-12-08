const videoMimes = new Set(['video/mp4', 'video/quicktime', 'video/webm']);
const videoExtension = /\.(mp4|mov|webm)$/i;

// File pickers and clipboard providers sometimes omit a MIME type. The gateway checks the bytes.
export function isVideoAttachment(file: Blob & { name?: string }): boolean {
  return videoMimes.has(file.type) ||
    ((!file.type || file.type === 'application/octet-stream') && videoExtension.test(file.name ?? ''));
}

export function isUnsupportedVideoAttachment(file: File): boolean {
  return !isVideoAttachment(file) && (file.type.startsWith('video/') || file.type === 'application/x-matroska' ||
    /\.(mkv|avi)$/i.test(file.name));
}

export function isMediaAttachment(file: File): boolean {
  return file.type.startsWith('image/') || isVideoAttachment(file) || isUnsupportedVideoAttachment(file);
}
