export function saveJSON(name: string, report: unknown) {
  const file = new Blob([JSON.stringify(report, null, 2) + '\n'], { type: 'application/json' });
  const url = URL.createObjectURL(file);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = name + '.json';
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
