// Takes the operations and the icon from the site, which has them from the gateway itself.
import { copyFileSync, readFileSync, writeFileSync } from 'node:fs';

const site = new URL('../../site/public/', import.meta.url);
const here = new URL('nodes/Wigwag/', import.meta.url);
const { areas } = JSON.parse(readFileSync(new URL('operations.json', site), 'utf8'));
for (const operations of Object.values(areas)) for (const o of operations) delete o.body;
writeFileSync(new URL('operations.json', here), JSON.stringify(areas));
copyFileSync(new URL('icon.svg', site), new URL('wigwag.svg', here));
