export function track(event: string, properties: Record<string, unknown> = {}): void {
  console.log(JSON.stringify({ event, properties, at: Date.now() }));
}
