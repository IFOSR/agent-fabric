import { loadConfig } from './config';
import { Services } from './services';
import { createApps } from './app';
import { log } from './util/log';

async function main(): Promise<void> {
  const config = loadConfig();
  const services = new Services(config);
  await services.recoverOnBoot();
  const { publicApp, internalApp } = await createApps(services);
  services.start();

  const expiry = setInterval(() => {
    void (async () => {
      try {
        const expired = await services.human.expireDue();
        for (const item of expired) {
          if (item.piDialogId) {
            await services.runtime.respondDialog(item.executionId, item.piDialogId, { cancelled: true });
          }
        }
      } catch (err) {
        log.error('expiry.sweep.failed', { error: (err as Error).message });
      }
    })();
  }, 10_000);
  expiry.unref?.();

  await internalApp.listen({ port: config.http.internalPort, host: config.http.internalHost });
  await publicApp.listen({ port: config.http.port, host: config.http.host });
  log.info('af.listening', {
    public: `http://${config.http.host}:${config.http.port}`,
    internal: `http://${config.http.internalHost}:${config.http.internalPort}`,
    dataDir: config.dataDirAbs,
    scenario: config.scenarioDirAbs,
  });

  let shuttingDown = false;
  const shutdown = async (signal: string) => {
    if (shuttingDown) return;
    shuttingDown = true;
    log.info('af.shutdown.begin', { signal });
    clearInterval(expiry);
    const watchdog = setTimeout(() => {
      log.error('af.shutdown.timeout', { afterMs: 8000 });
      process.exit(1);
    }, 8000);
    watchdog.unref?.();
    try {
      await publicApp.close();
      await internalApp.close();
      await services.shutdown();
    } catch (err) {
      log.error('af.shutdown.failed', { error: (err as Error).message });
    }
    clearTimeout(watchdog);
    log.info('af.shutdown.done');
    process.exit(0);
  };
  process.on('SIGINT', () => void shutdown('SIGINT'));
  process.on('SIGTERM', () => void shutdown('SIGTERM'));
}

void main().catch((err) => {
  log.error('af.boot.failed', { error: (err as Error).message, stack: (err as Error).stack });
  process.exit(1);
});
