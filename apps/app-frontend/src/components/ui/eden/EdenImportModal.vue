<script setup lang="ts">
import { injectNotificationManager, NewModal } from '@modrinth/ui'
import { open } from '@tauri-apps/plugin-dialog'
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'

import EdenIcon from '@/components/ui/eden/EdenIcon.vue'
import {
	jobPercent,
	jobPhaseLabel,
	jobProgressText,
	useEdenDownloads,
} from '@/composables/eden/downloads'
import { import_detect_launchers, import_scan_folder } from '@/helpers/import.js'
import {
	getErrorMessage,
	install_import_instance,
	install_job_retry,
	installJobInstanceId,
	type InstallJobSnapshot,
	isInstallJobFinished,
} from '@/helpers/install'

interface ImportableInstance {
	id: string
	name: string
	game_version: string | null
	loader: string | null
	loader_version: string | null
	mod_count: number | null
	shared_folder: boolean
}

interface FoundLauncher {
	launcher_type: string
	name: string
	path: string | null
	instances: ImportableInstance[]
	error: string | null
}

/** One instance being imported; `error` is set when the launcher refused to start the import. */
interface ImportEntry {
	key: string
	name: string
	launcher: FoundLauncher
	instanceId: string
	jobId: string | null
	error: string | null
}

const LOADERS: Record<string, string> = {
	fabric: 'Fabric',
	forge: 'Forge',
	neoforge: 'NeoForge',
	quilt: 'Quilt',
}

const { handleError } = injectNotificationManager()
const router = useRouter()
const downloads = useEdenDownloads()

const modal = ref<InstanceType<typeof NewModal> | null>(null)
const step = ref<'choose' | 'progress'>('choose')
const scanning = ref(false)
const starting = ref(false)
const scanMessage = ref<string | null>(null)
const launchers = ref<FoundLauncher[]>([])
const selected = ref<Set<string>>(new Set())
const entries = ref<ImportEntry[]>([])

const installed = computed(() => launchers.value.filter((launcher) => launcher.path))
const missing = computed(() => launchers.value.filter((launcher) => !launcher.path))

const instanceKey = (launcher: FoundLauncher, id: string) => `${launcher.path}\n${id}`

const rows = computed(() =>
	entries.value.map((entry) => ({
		entry,
		job: downloads.jobs.value.find((job) => job.job_id === entry.jobId) as
			| InstallJobSnapshot
			| undefined,
	})),
)
const isFinished = (row: (typeof rows.value)[number]) =>
	!!row.entry.error || (!!row.job && isInstallJobFinished(row.job.status))
const finishedCount = computed(() => rows.value.filter(isFinished).length)
const succeededCount = computed(
	() => rows.value.filter(({ job }) => job?.status === 'succeeded').length,
)
const allFinished = computed(() => !starting.value && finishedCount.value === rows.value.length)

async function detect() {
	scanning.value = true
	scanMessage.value = null
	try {
		launchers.value = await import_detect_launchers()
		const known = new Set(
			installed.value.flatMap((launcher) =>
				launcher.instances.map(({ id }) => instanceKey(launcher, id)),
			),
		)
		selected.value = new Set([...selected.value].filter((key) => known.has(key)))
	} catch (error) {
		scanMessage.value = `Не удалось найти лаунчеры: ${getErrorMessage(error)}`
	} finally {
		scanning.value = false
	}
}

async function show() {
	// A running import stays on screen when the window is opened again.
	if (step.value === 'progress' && allFinished.value) reset()
	modal.value?.show()
	if (step.value === 'choose') await detect()
}

function reset() {
	step.value = 'choose'
	entries.value = []
	selected.value = new Set()
}

async function importMore() {
	reset()
	await detect()
}

async function chooseFolder() {
	try {
		const path = await open({ multiple: false, directory: true })
		if (!path) return
		scanning.value = true
		scanMessage.value = null
		const found: FoundLauncher | null = await import_scan_folder(path)
		if (!found) {
			scanMessage.value =
				'В этой папке сборки не найдены. Выберите папку лаунчера, папку instances или папку самой сборки.'
			return
		}
		launchers.value = [found, ...launchers.value.filter((other) => other.path !== found.path)]
		selected.value = new Set([
			...selected.value,
			...found.instances.map(({ id }) => instanceKey(found, id)),
		])
	} catch (error) {
		scanMessage.value = `Не удалось прочитать папку: ${getErrorMessage(error)}`
	} finally {
		scanning.value = false
	}
}

function toggle(launcher: FoundLauncher, id: string) {
	const key = instanceKey(launcher, id)
	const next = new Set(selected.value)
	if (!next.delete(key)) next.add(key)
	selected.value = next
}

const allSelected = (launcher: FoundLauncher) =>
	launcher.instances.every(({ id }) => selected.value.has(instanceKey(launcher, id)))

function toggleAll(launcher: FoundLauncher) {
	const select = !allSelected(launcher)
	const next = new Set(selected.value)
	for (const { id } of launcher.instances) {
		const key = instanceKey(launcher, id)
		if (select) next.add(key)
		else next.delete(key)
	}
	selected.value = next
}

async function startEntry(entry: ImportEntry) {
	entry.error = null
	try {
		const job = entry.jobId
			? await install_job_retry(entry.jobId)
			: await install_import_instance(
					entry.launcher.launcher_type,
					entry.launcher.path ?? '',
					entry.instanceId,
				)
		entry.jobId = job.job_id
	} catch (error) {
		entry.error = getErrorMessage(error)
	}
	await downloads.refresh()
}

async function startImport() {
	entries.value = installed.value.flatMap((launcher) =>
		launcher.instances
			.filter(({ id }) => selected.value.has(instanceKey(launcher, id)))
			.map((instance) => ({
				key: instanceKey(launcher, instance.id),
				name: instance.name,
				launcher,
				instanceId: instance.id,
				jobId: null,
				error: null,
			})),
	)
	step.value = 'progress'
	starting.value = true
	for (const entry of entries.value) await startEntry(entry)
	starting.value = false
}

function details(instance: ImportableInstance) {
	const loader = instance.loader && (LOADERS[instance.loader] ?? instance.loader)
	return [
		instance.game_version && `Minecraft ${instance.game_version}`,
		loader && [loader, instance.loader_version].filter(Boolean).join(' '),
		instance.mod_count ? `модов: ${instance.mod_count}` : null,
	]
		.filter(Boolean)
		.join(' · ')
}

function rowError({ entry, job }: (typeof rows.value)[number]) {
	if (entry.error) return entry.error
	if (job?.status === 'canceled') return 'Перенос отменён.'
	if (job?.status === 'failed' || job?.status === 'interrupted') {
		return job.error?.message ?? 'Перенос прерван.'
	}
	return null
}

async function openInstance(job: InstallJobSnapshot) {
	const id = installJobInstanceId(job)
	if (!id) return
	modal.value?.hide()
	await router.push(`/instance/${encodeURIComponent(id)}`).catch(handleError)
}

async function openDownloads() {
	modal.value?.hide()
	await router.push('/downloads').catch(handleError)
}

defineExpose({ show })
</script>

<template>
	<NewModal ref="modal" header="Перенос сборок" max-width="720px" width="720px">
		<div v-if="step === 'choose'" class="eden-import">
			<p class="eden-import__lead">
				Отметьте сборки, которые нужно перенести. Моды, миры, настройки и ресурспаки копируются, в
				старом лаунчере ничего не меняется.
			</p>

			<div v-if="scanning" class="eden-import__scan" role="status">
				Ищем установленные лаунчеры…
				<div class="eden-progress eden-progress--indeterminate">
					<div class="eden-progress__bar"></div>
				</div>
			</div>
			<p v-if="scanMessage" class="eden-import__error" role="alert">{{ scanMessage }}</p>

			<section
				v-for="launcher in installed"
				:key="launcher.path ?? launcher.launcher_type"
				class="eden-import__launcher"
			>
				<header>
					<div>
						<h3>{{ launcher.name }}</h3>
						<span :title="launcher.path ?? undefined">{{ launcher.path }}</span>
					</div>
					<button
						v-if="launcher.instances.length > 1"
						type="button"
						class="eden-btn eden-btn--ghost eden-btn--compact"
						@click="toggleAll(launcher)"
					>
						{{ allSelected(launcher) ? 'Снять все' : 'Выбрать все' }}
					</button>
				</header>
				<p v-if="launcher.error" class="eden-import__error">
					Не удалось прочитать сборки: {{ launcher.error }}
				</p>
				<label v-for="instance in launcher.instances" :key="instance.id" class="eden-import__item">
					<input
						type="checkbox"
						:checked="selected.has(instanceKey(launcher, instance.id))"
						@change="toggle(launcher, instance.id)"
					/>
					<span class="eden-import__check" aria-hidden="true">
						<EdenIcon name="check" :size="14" />
					</span>
					<span class="eden-import__text">
						<strong>{{ instance.name }}</strong>
						<span v-if="details(instance)">{{ details(instance) }}</span>
						<span v-if="instance.shared_folder">
							Общая папка .minecraft: миры и настройки попадут в каждую выбранную версию
						</span>
					</span>
				</label>
			</section>

			<div v-if="!scanning && installed.length === 0" class="eden-import__empty">
				Сборки других лаунчеров не найдены в обычных местах. Укажите папку вручную.
			</div>
			<p v-if="!scanning && missing.length" class="eden-import__note">
				Не найдены: {{ missing.map((launcher) => launcher.name).join(', ') }}. Если лаунчер
				установлен в другое место, выберите его папку.
			</p>
		</div>

		<div v-else class="eden-import" aria-live="polite">
			<p class="eden-import__lead">
				<template v-if="allFinished">
					Перенесено: {{ succeededCount }} из {{ rows.length }}.
				</template>
				<template v-else>
					Готово {{ finishedCount }} из {{ rows.length }}. Окно можно закрыть: перенос продолжится,
					а прогресс будет виден в «Загрузках».
				</template>
			</p>
			<article v-for="row in rows" :key="row.entry.key" class="eden-import__job">
				<div class="eden-import__job-title">
					<div class="eden-import__text">
						<strong>{{ row.entry.name }}</strong>
						<span>{{ row.entry.launcher.name }}</span>
					</div>
					<span v-if="row.job?.status === 'succeeded'" class="eden-chip eden-chip--success">
						Готово
					</span>
					<span v-else-if="rowError(row)" class="eden-chip eden-chip--error">Ошибка</span>
					<strong v-else-if="row.job && jobPercent(row.job) !== null">
						{{ jobPercent(row.job) }}%
					</strong>
				</div>
				<template v-if="!isFinished(row)">
					<div
						class="eden-progress"
						:class="{
							'eden-progress--indeterminate': !row.job || jobPercent(row.job) === null,
						}"
						role="progressbar"
						:aria-label="`Перенос: ${row.entry.name}`"
						aria-valuemin="0"
						aria-valuemax="100"
						:aria-valuenow="row.job ? (jobPercent(row.job) ?? undefined) : undefined"
					>
						<div
							class="eden-progress__bar"
							:style="
								row.job && jobPercent(row.job) !== null
									? { width: `${jobPercent(row.job)}%` }
									: undefined
							"
						></div>
					</div>
					<div class="eden-import__meta">
						<span>{{ row.job ? jobPhaseLabel(row.job) : 'Ставим в очередь' }}</span>
						<span v-if="row.job">{{ jobProgressText(row.job) }}</span>
					</div>
				</template>
				<p v-if="rowError(row)" class="eden-import__error" role="alert">{{ rowError(row) }}</p>
				<div v-if="!starting && isFinished(row)" class="eden-import__job-actions">
					<button
						v-if="row.job?.status === 'succeeded'"
						type="button"
						class="eden-btn eden-btn--secondary eden-btn--compact"
						@click="openInstance(row.job)"
					>
						Открыть сборку
					</button>
					<button
						v-else
						type="button"
						class="eden-btn eden-btn--secondary eden-btn--compact"
						@click="startEntry(row.entry)"
					>
						<EdenIcon name="refresh" :size="16" />
						Повторить
					</button>
				</div>
			</article>
		</div>

		<template #actions>
			<div v-if="step === 'choose'" class="eden-import__actions">
				<button
					type="button"
					class="eden-btn eden-btn--secondary"
					:disabled="scanning"
					@click="chooseFolder"
				>
					<EdenIcon name="folder" :size="18" />
					Выбрать папку
				</button>
				<button type="button" class="eden-btn eden-btn--ghost" :disabled="scanning" @click="detect">
					<EdenIcon name="refresh" :size="18" />
					Найти заново
				</button>
				<button
					type="button"
					class="eden-btn eden-btn--primary eden-import__start"
					:disabled="scanning || selected.size === 0"
					@click="startImport"
				>
					{{ selected.size ? `Перенести (${selected.size})` : 'Перенести' }}
				</button>
			</div>
			<div v-else class="eden-import__actions">
				<button type="button" class="eden-btn eden-btn--secondary" @click="openDownloads">
					Открыть «Загрузки»
				</button>
				<button
					v-if="allFinished"
					type="button"
					class="eden-btn eden-btn--ghost"
					@click="importMore"
				>
					Перенести ещё
				</button>
				<button
					type="button"
					class="eden-btn eden-btn--primary eden-import__start"
					@click="modal?.hide()"
				>
					{{ allFinished ? 'Готово' : 'Свернуть' }}
				</button>
			</div>
		</template>
	</NewModal>
</template>

<style scoped lang="scss">
.eden-import {
	display: flex;
	flex-direction: column;
	gap: 16px;
}

.eden-import__lead,
.eden-import__note,
.eden-import__empty,
.eden-import__error {
	margin: 0;
	color: var(--eden-text-secondary);
	font-size: 13px;
	line-height: 1.6;
}

.eden-import__error {
	color: var(--eden-error);
	overflow-wrap: anywhere;
}

.eden-import__scan {
	display: flex;
	flex-direction: column;
	gap: 10px;
	color: var(--eden-text);
	font-size: 13px;
}

.eden-import__launcher {
	display: flex;
	flex-direction: column;
	overflow: hidden;
	border: 1px solid var(--eden-border);
	border-radius: var(--eden-radius-card);
	background: var(--eden-surface);

	header {
		display: flex;
		min-height: 60px;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 8px 8px 8px 16px;

		> div {
			min-width: 0;
		}

		span {
			display: block;
			overflow: hidden;
			color: var(--eden-text-secondary);
			font-size: 12px;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
	}

	h3 {
		margin: 0;
		color: var(--eden-text);
		font-size: 15px;
		font-weight: 650;
	}

	> .eden-import__error {
		padding: 0 16px 16px;
	}
}

.eden-import__item {
	position: relative;
	display: flex;
	align-items: center;
	gap: 14px;
	padding: 12px 16px;
	border-top: 1px solid var(--eden-border);
	cursor: pointer;

	&:hover {
		background: var(--eden-surface-raised);
	}

	// The shared input styles hide the native mark, so the box is drawn next to the real checkbox.
	input {
		position: absolute;
		width: 1px;
		min-width: 0;
		height: 1px;
		min-height: 0;
		padding: 0;
		opacity: 0;
	}

	input:checked + .eden-import__check {
		border-color: var(--eden-accent);
		color: var(--eden-on-accent);
		background: var(--eden-accent);
	}

	input:focus-visible + .eden-import__check {
		outline: 2px solid var(--eden-accent-text);
		outline-offset: 2px;
	}
}

.eden-import__check {
	display: grid;
	width: 20px;
	height: 20px;
	box-sizing: border-box;
	flex: 0 0 auto;
	place-items: center;
	border: 1px solid var(--eden-border-strong);
	border-radius: 6px;
	color: transparent;
	background: var(--eden-surface-raised);
}

.eden-import__text {
	display: flex;
	min-width: 0;
	flex-direction: column;
	gap: 2px;

	strong {
		overflow: hidden;
		color: var(--eden-text);
		font-size: 14px;
		text-overflow: ellipsis;
	}

	span {
		color: var(--eden-text-secondary);
		font-size: 12px;
	}
}

.eden-import__job {
	display: flex;
	flex-direction: column;
	gap: 10px;
	padding: 14px 16px;
	border: 1px solid var(--eden-border);
	border-radius: var(--eden-radius-card);
	background: var(--eden-surface);
}

.eden-import__job-title,
.eden-import__meta,
.eden-import__actions {
	display: flex;
	flex-wrap: wrap;
	align-items: center;
	justify-content: space-between;
	gap: 8px 12px;
}

.eden-import__job-title > strong {
	color: var(--eden-text);
	font-variant-numeric: tabular-nums;
}

.eden-import__meta {
	color: var(--eden-text-secondary);
	font-size: 12px;
	font-variant-numeric: tabular-nums;
}

.eden-import__actions {
	justify-content: flex-start;
}

.eden-import__start {
	margin-left: auto;
}
</style>
