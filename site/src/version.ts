// The version the page names is the one in sesync's own manifest, so a release cannot leave the page behind.
import manifest from '../../sesync/Cargo.toml?raw';

const found = manifest.match(/^version = "([^"]+)"/m);
if (!found) throw new Error('sesync/Cargo.toml has no version line');
export const version = `v${found[1]}`;
