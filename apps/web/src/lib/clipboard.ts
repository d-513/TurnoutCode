/** `navigator.clipboard` only exists on https and localhost, and the Hub is often opened as http://<computer>. */
export async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard) return navigator.clipboard.writeText(text).then(() => true, () => false);
  const back = document.activeElement as HTMLElement | null;
  const el = document.createElement("textarea");
  el.value = text;
  el.style.cssText = "position:fixed;opacity:0";
  document.body.append(el);
  el.select();
  const ok = document.execCommand("copy");
  el.remove();
  back?.focus({ preventScroll: true });
  return ok;
}
