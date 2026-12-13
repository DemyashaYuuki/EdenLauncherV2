import type { AbstractWebNotificationManager } from '@modrinth/ui'
import { provideInstanceImport } from '@modrinth/ui'
import { open } from '@tauri-apps/plugin-dialog'

import {
	get_importable_instances,
	import_detect_launchers,
	import_instance,
} from '@/helpers/import.js'

interface DetectedLauncher {
	launcher_type: string
	path: string | null
	instances: { id: string }[]
}

export function setupInstanceImportProvider(
	notificationManager: AbstractWebNotificationManager,
	openImport: () => void,
) {
	const { handleError } = notificationManager

	provideInstanceImport({
		openImport,
		async getDetectedLaunchers() {
			const launchers: DetectedLauncher[] = await import_detect_launchers()
			return launchers.flatMap(({ launcher_type, path, instances }) =>
				path && instances.length > 0
					? [{ name: launcher_type, path, instances: instances.map(({ id }) => id) }]
					: [],
			)
		},
		async getImportableInstances(launcherName: string, path: string) {
			return (await get_importable_instances(launcherName, path)) ?? []
		},
		async importInstances(selections) {
			for (const sel of selections) {
				for (const instanceName of sel.instanceNames) {
					await import_instance(sel.launcher, sel.path, instanceName).catch(handleError)
				}
			}
		},
		async selectDirectory() {
			const result = await open({ multiple: false, directory: true })
			return result?.toString() ?? null
		},
	})
}
