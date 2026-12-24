// Size of the download that an installation needs: all layers of the images for amd64, each counted once.
import { docker } from './docker.mjs';

const read = (reference) => JSON.parse(docker('buildx', 'imagetools', 'inspect', '--raw', reference));

export function download(images) {
  const layers = new Map();
  for (const image of images) {
    let manifest = read(image);
    if (manifest.manifests) {
      const { digest } = manifest.manifests.find(({ platform }) => platform?.architecture === 'amd64' && platform.os === 'linux');
      const colon = image.lastIndexOf(':');
      manifest = read(`${image.slice(0, colon)}@${digest}`);
    }
    for (const { digest, size } of manifest.layers) layers.set(digest, size);
  }
  const total = [...layers.values()].reduce((sum, size) => sum + size, 0);
  return { containers: images.length, megabytes: Math.round(total / 1e6) };
}
