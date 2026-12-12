import { getTouchIdStatus, type TouchIdStatus } from './ipc';

export const unavailableTouchId: TouchIdStatus = {
  available: false,
  enrolled: false,
  canEnroll: false,
  canUnlock: false,
};

export function watchTouchIdStatus(path: string | null, update: (status: TouchIdStatus) => void) {
  let stopped = false;
  let checking = false;

  async function refresh() {
    if (checking || document.hidden) return;
    checking = true;
    try {
      const status = await getTouchIdStatus(path);
      if (!stopped) update(status);
    } catch {
      if (!stopped) update(unavailableTouchId);
    } finally {
      checking = false;
    }
  }

  void refresh();
  window.addEventListener('focus', refresh);
  const timer = window.setInterval(refresh, 2000);
  return () => {
    stopped = true;
    window.removeEventListener('focus', refresh);
    window.clearInterval(timer);
  };
}
