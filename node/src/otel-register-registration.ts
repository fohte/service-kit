import { register as registerAsync } from 'node:module'

export type SyncHooksApi = {
  register(options: { include: string[] }): void
  supportsSyncHooks(): boolean
}

export function registerOtelHooks(
  syncHooksApi: SyncHooksApi | undefined,
  parentURL: string,
): void {
  if (syncHooksApi?.supportsSyncHooks() === true) {
    syncHooksApi.register({
      include: ['http', 'https', 'node:http', 'node:https'],
    })
    return
  }

  // eslint-disable-next-line @typescript-eslint/no-deprecated -- fallback for when `module.registerHooks()` is missing, buggy (nodejs/node#59929), or its loader cannot be imported
  registerAsync('@opentelemetry/instrumentation/hook.mjs', parentURL)
}
