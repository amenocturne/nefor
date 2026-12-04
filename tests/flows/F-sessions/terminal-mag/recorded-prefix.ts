// Keep the recorder's exact bytes, cutting at shutdown if it settled the sibling.
const [source, target] = Bun.argv.slice(2);
const bytes = Buffer.from(await Bun.file(source).arrayBuffer());
let offset = 0;
let cut = bytes.length;
let sibling: string | undefined;
let busy = false;
while (offset < bytes.length) {
  const end = bytes.indexOf(10, offset);
  if (end < 0) throw new Error('incomplete recorder line');
  const row = JSON.parse(bytes.toString('utf8', offset, end));
  if (row.origin === 'step' && row.target == null && typeof row.payload === 'string') {
    const event = JSON.parse(row.payload);
    const b = event.body;
    if (event.from === 'mag' && b?.kind === 'mag.run_started' && b.run_name === 'unfinished-witness') {
      sibling = b.run_id;
    } else if (event.from === 'mag' && sibling && b?.run_id === sibling) {
      if (b.kind === 'mag.actor_busy' && b.id === 'hold') busy = true;
      if (b.kind === 'mag.run_result' || b.kind === 'mag.run_complete') {
        cut = offset;
        break;
      }
    }
  }
  offset = end + 1;
}
if (!sibling || !busy) throw new Error('recorder did not observe the unfinished sibling running hold');
await Bun.write(target, bytes.subarray(0, cut));
