<script setup lang="ts">
import { HomeIcon } from '@modrinth/assets'
import { injectNotificationManager } from '@modrinth/ui'
import { openUrl } from '@tauri-apps/plugin-opener'
import { useTimeoutFn } from '@vueuse/core'
import dayjs from 'dayjs'
import { Dropdown } from 'floating-vue'
import { computed, inject, onMounted, onUnmounted, type Ref, ref, watch } from 'vue'
import { useRouter } from 'vue-router'

import EdenIcon from '@/components/ui/eden/EdenIcon.vue'
import RecentWorldsList from '@/components/ui/world/RecentWorldsList.vue'
import { formatBytes, useEdenWorldInstall } from '@/composables/eden/edenworld-install'
import { useEdenServerStatus } from '@/composables/eden/server-status'
import {
	EDENSCORD_URL,
	EDENWORLD_DISCORD_URL,
	EDENWORLD_GAME_VERSION,
	EDENWORLD_HELP_URL,
	EDENWORLD_INSTANCE_NAME,
	EDENWORLD_PROJECT_URL,
	EDENWORLD_TELEGRAM_URL,
	EDENWORLD_VOTE_URL,
} from '@/helpers/edenworld'
import { instance_listener, process_listener } from '@/helpers/events'
import { install_existing_instance } from '@/helpers/install'
import { kill, list, run } from '@/helpers/instance'
import { get_by_instance_id } from '@/helpers/process'
import type { GameInstance } from '@/helpers/types'
import { showInstanceInFolder } from '@/helpers/utils.js'
import { start_join_server } from '@/helpers/worlds'
import { useRootBreadcrumb } from '@/providers/breadcrumbs'
import { handleSevereError } from '@/store/error.js'

const { handleError } = injectNotificationManager()
const router = useRouter()
const {
	address: serverAddress,
	failed: serverFailed,
	loading: serverLoading,
	online: serverOnline,
	ping: serverPing,
	playersLabel,
	refresh: refreshServer,
	stateLabel: serverState,
} = useEdenServerStatus()
const {
	stage: installStage,
	progress,
	percent,
	errorMessage: installError,
	install,
} = useEdenWorldInstall()
const showPlayers = inject<() => void>('showEdenPlayers', () => undefined)
const accountsCard = inject<Ref<{ accountName?: string | null } | null> | null>(
	'accountsCard',
	null,
)
const greeting = computed(() => {
	const name = accountsCard?.value?.accountName
	return name ? `Рады видеть тебя, ${name}` : 'Рады видеть тебя в EdenWorld'
})

useRootBreadcrumb({
	slot: 'root',
	id: 'home',
	label: 'Главная',
	to: '/',
	visual: { type: 'icon', component: HomeIcon },
})

const instances = ref<GameInstance[]>([])
const listState = ref<'loading' | 'ready' | 'error'>('loading')
const playing = ref(false)
const launching = ref(false)
const repairing = ref(false)
const stopping = ref(false)
const offline = ref(!navigator.onLine)
const addressCopied = ref(false)
const { start: clearCopyFeedback } = useTimeoutFn(() => (addressCopied.value = false), 2400, {
	immediate: false,
})

const recentInstances = computed(() =>
	instances.value
		.filter((instance) => instance.last_played)
		.sort((a, b) => dayjs(b.last_played).diff(dayjs(a.last_played))),
)
const edenWorldInstance = computed(() => {
	const matches = instances.value.filter(
		(instance) =>
			instance.link?.type !== 'server_project' &&
			instance.link?.type !== 'server_project_modpack' &&
			instance.name.toLowerCase().includes('edenworld') &&
			instance.game_version === EDENWORLD_GAME_VERSION,
	)
	return (
		matches.find(
			(instance) =>
				instance.name === EDENWORLD_INSTANCE_NAME && instance.install_stage === 'installed',
		) ??
		matches.find((instance) => instance.install_stage === 'installed') ??
		matches.find((instance) => instance.name === EDENWORLD_INSTANCE_NAME) ??
		matches[0]
	)
})
const instanceId = computed(() => edenWorldInstance.value?.id)
const instanceReady = computed(() => edenWorldInstance.value?.install_stage === 'installed')
const loaderLabel = computed(() => {
	const loader = edenWorldInstance.value?.loader ?? 'fabric'
	return loader.charAt(0).toUpperCase() + loader.slice(1)
})
const primaryActions = {
	loading: { label: 'Проверяем сборку…', icon: 'refresh' },
	retry: { label: 'Проверить сборку', icon: 'refresh' },
	install: { label: 'Установить EdenWorld', icon: 'download' },
	downloading: { label: 'Загрузка…', icon: 'download' },
	installing: { label: 'Установка…', icon: 'refresh' },
	repair: { label: 'Завершить установку', icon: 'download' },
	blocked: { label: 'Открыть профиль', icon: 'shield' },
	play: { label: 'Играть в EdenWorld', icon: 'play' },
	launching: { label: 'Запуск…', icon: 'refresh' },
	running: { label: 'Игра запущена', icon: 'check' },
} as const

const primaryState = computed<keyof typeof primaryActions>(() => {
	if (playing.value) return 'running'
	if (launching.value) return 'launching'
	if (installStage.value === 'downloading') return 'downloading'
	if (
		installStage.value === 'installing' ||
		repairing.value ||
		edenWorldInstance.value?.install_stage.includes('installing')
	)
		return 'installing'
	if (listState.value === 'loading') return 'loading'
	if (listState.value === 'error') return 'retry'
	if (!edenWorldInstance.value) return 'install'
	if (edenWorldInstance.value.quarantined) return 'blocked'
	return instanceReady.value ? 'play' : 'repair'
})
const primaryAction = computed(() => primaryActions[primaryState.value])
const primaryDisabled = computed(() => {
	if (primaryState.value === 'install' || primaryState.value === 'repair') return offline.value
	return !['play', 'blocked', 'retry'].includes(primaryState.value)
})
const showProgress = computed(
	() => primaryState.value === 'downloading' || primaryState.value === 'installing',
)
const launchStatus = computed(() => {
	if (primaryState.value === 'running') return 'Minecraft открыт'
	if (primaryState.value === 'launching') return 'Готовим запуск'
	if (primaryState.value === 'downloading') {
		const { downloaded, total } = progress.value
		return total
			? `${formatBytes(downloaded)} из ${formatBytes(total)}`
			: `Загружено ${formatBytes(downloaded)}`
	}
	if (primaryState.value === 'installing') return 'Устанавливаем игровые файлы'
	if (primaryState.value === 'loading') return 'Читаем библиотеку'
	if (primaryState.value === 'retry') return 'Не удалось прочитать библиотеку'
	if (primaryState.value === 'blocked') return 'Профиль требует внимания'
	if (primaryState.value === 'play') return 'Сборка готова к запуску'
	if (offline.value) return 'Для установки нужна сеть'
	if (installStage.value === 'error') return installError.value || 'Не удалось установить сборку'
	return primaryState.value === 'repair' ? 'Установка не завершена' : 'Сборка ещё не установлена'
})
const launchIssue = computed(
	() =>
		primaryState.value === 'retry' ||
		primaryState.value === 'blocked' ||
		primaryState.value === 'repair' ||
		(primaryState.value === 'install' && (offline.value || installStage.value === 'error')),
)

let instanceRequest = 0
let processRequest = 0
let disposed = false
const unlisten: (() => void)[] = []

function syncNetworkState() {
	offline.value = !navigator.onLine
}

async function refreshInstances() {
	const request = ++instanceRequest
	try {
		const next = await list()
		if (request !== instanceRequest) return
		instances.value = next
		listState.value = 'ready'
	} catch (error) {
		if (request !== instanceRequest) return
		listState.value = 'error'
		handleError(error as Error)
	}
}

async function refreshPlaying() {
	const id = instanceId.value
	const request = ++processRequest
	if (!id) {
		playing.value = false
		return
	}
	const processes = await get_by_instance_id(id).catch(() => null)
	if (request === processRequest && Array.isArray(processes)) {
		playing.value = processes.length > 0
	}
}

watch(instanceId, () => {
	playing.value = false
	void refreshPlaying()
})

onMounted(async () => {
	window.addEventListener('offline', syncNetworkState)
	window.addEventListener('online', syncNetworkState)
	const listeners = await Promise.allSettled([
		instance_listener(() => void refreshInstances()),
		process_listener((event: { instance_id: string; event: string }) => {
			if (event.instance_id !== instanceId.value) return
			processRequest++
			if (event.event === 'launched') playing.value = true
			if (event.event === 'finished') void refreshPlaying()
		}),
	])
	for (const listener of listeners) {
		if (listener.status === 'fulfilled') {
			if (disposed) listener.value()
			else unlisten.push(listener.value)
		} else if (!disposed) {
			handleError(listener.reason)
		}
	}
	if (!disposed) await refreshInstances()
})

onUnmounted(() => {
	disposed = true
	instanceRequest++
	processRequest++
	unlisten.forEach((removeListener) => removeListener())
	window.removeEventListener('offline', syncNetworkState)
	window.removeEventListener('online', syncNetworkState)
})

async function openProjectLink(url: string) {
	await openUrl(url).catch(handleError)
}

async function copyServerAddress() {
	try {
		await navigator.clipboard.writeText(serverAddress)
		addressCopied.value = true
		clearCopyFeedback()
	} catch (error) {
		handleError(error as Error)
	}
}

async function handlePrimaryAction() {
	if (primaryDisabled.value) return
	switch (primaryState.value) {
		case 'retry':
			listState.value = 'loading'
			await refreshInstances()
			break
		case 'install':
			await installEdenWorld()
			break
		case 'repair':
			await repairEdenWorld()
			break
		case 'blocked':
			if (instanceId.value) await router.push({ name: 'Mods', params: { id: instanceId.value } })
			break
		case 'play':
			await playEdenWorld()
			break
	}
}

async function installEdenWorld() {
	try {
		const job = await install()
		await refreshInstances()
		const id = job.instance_id ?? job.target.instance_id
		if (!disposed && id) await router.push({ name: 'Mods', params: { id } })
	} catch (error) {
		handleError(error as Error)
	}
}

async function repairEdenWorld() {
	const id = instanceId.value
	if (!id) return
	repairing.value = true
	try {
		await install_existing_instance(id, false)
		await refreshInstances()
	} catch (error) {
		handleError(error as Error)
	} finally {
		repairing.value = false
	}
}

async function playEdenWorld(joinServer = false) {
	const id = instanceId.value
	if (!id || primaryState.value !== 'play' || (joinServer && offline.value)) return
	launching.value = true
	try {
		if (joinServer) await start_join_server(id, serverAddress)
		else await run(id)
		await refreshPlaying()
	} catch (error) {
		handleSevereError(error, { instanceId: id })
	} finally {
		launching.value = false
	}
}

async function stopEdenWorld() {
	const id = instanceId.value
	if (!id || stopping.value) return
	stopping.value = true
	try {
		await kill(id)
		await refreshPlaying()
	} catch (error) {
		handleError(error as Error)
	} finally {
		stopping.value = false
	}
}

async function openInstance(page: 'Mods' | 'Logs' = 'Mods') {
	if (instanceId.value) await router.push({ name: page, params: { id: instanceId.value } })
}

async function openFolder() {
	if (instanceId.value) await showInstanceInFolder(instanceId.value).catch(handleError)
}
</script>

<template>
	<div class="eden-page eden-home">
		<header class="eden-page-header">
			<div>
				<h1>Главная</h1>
				<p>{{ greeting }}</p>
			</div>
		</header>

		<section class="eden-hero" aria-labelledby="eden-hero-title">
			<div class="eden-hero__art" aria-hidden="true"></div>
			<div class="eden-hero__scrim" aria-hidden="true"></div>
			<div class="eden-hero__content">
				<p class="eden-eyebrow eden-hero__eyebrow">Твой мир начинается здесь</p>
				<h2 id="eden-hero-title" class="eden-hero__title">EdenWorld</h2>
				<p class="eden-hero__lead">
					Настоящая ваниль. Свои люди.<br />
					Всё готово для нового приключения.
				</p>
				<div class="eden-hero__chips">
					<span class="eden-hero__chip">{{ EDENWORLD_GAME_VERSION }}</span>
					<span class="eden-hero__chip">Официальная сборка</span>
				</div>
				<div class="eden-hero__actions">
					<button
						type="button"
						class="eden-btn eden-btn--primary eden-hero__play"
						:class="{ 'eden-hero__play--running': primaryState === 'running' }"
						:disabled="primaryDisabled"
						:aria-busy="showProgress || primaryState === 'launching'"
						@click="handlePrimaryAction"
					>
						<EdenIcon
							:name="primaryAction.icon"
							:size="18"
							:class="{
								'eden-spin': primaryState === 'installing' || primaryState === 'downloading',
							}"
						/>
						{{
							primaryState === 'downloading' && percent !== null
								? `Загрузка · ${percent}%`
								: primaryAction.label
						}}
					</button>
					<Dropdown placement="bottom-start" :triggers="['click']" :hide-triggers="['click']">
						<button
							type="button"
							class="eden-btn eden-btn--icon eden-hero__more"
							aria-label="Другие действия со сборкой EdenWorld"
						>
							<EdenIcon name="more" />
						</button>
						<template #popper="{ hide }">
							<div class="eden-menu" role="menu">
								<button
									v-if="instanceReady"
									type="button"
									role="menuitem"
									:disabled="primaryState !== 'play' || offline"
									@click="(hide(), playEdenWorld(true))"
								>
									<EdenIcon name="server" :size="18" /> Войти на сервер
								</button>
								<button
									v-if="edenWorldInstance"
									type="button"
									role="menuitem"
									@click="(hide(), openInstance())"
								>
									<EdenIcon name="library" :size="18" /> Открыть сборку
								</button>
								<button
									v-if="edenWorldInstance"
									type="button"
									role="menuitem"
									@click="(hide(), openFolder())"
								>
									<EdenIcon name="folder" :size="18" /> Папка сборки
								</button>
								<button
									v-if="instanceId"
									type="button"
									role="menuitem"
									@click="(hide(), openInstance('Logs'))"
								>
									<EdenIcon name="code" :size="18" /> Журналы
								</button>
								<button
									v-if="playing"
									:disabled="stopping"
									type="button"
									role="menuitem"
									class="eden-menu__danger"
									@click="(hide(), stopEdenWorld())"
								>
									<EdenIcon name="close" :size="18" /> Остановить игру
								</button>
								<button
									type="button"
									role="menuitem"
									@click="(hide(), openProjectLink(EDENWORLD_HELP_URL))"
								>
									<EdenIcon name="shield" :size="18" /> Как попасть на сервер
								</button>
							</div>
						</template>
					</Dropdown>
					<span
						class="eden-status eden-hero__status"
						:class="{
							'eden-status--success': primaryState === 'play' || primaryState === 'running',
							'eden-status--error': launchIssue,
							'eden-status--pending':
								showProgress || primaryState === 'launching' || primaryState === 'loading',
						}"
						role="status"
					>
						<EdenIcon v-if="launchIssue" name="warning" :size="16" />
						<span v-else class="eden-status-dot"></span>
						{{ launchStatus }}
					</span>
				</div>
				<div v-if="showProgress" class="eden-hero__progress">
					<div
						class="eden-progress"
						:class="{
							'eden-progress--indeterminate': percent === null || primaryState === 'installing',
						}"
						role="progressbar"
						:aria-valuenow="primaryState === 'downloading' ? (percent ?? undefined) : undefined"
						aria-valuemin="0"
						aria-valuemax="100"
						aria-label="Установка EdenWorld"
					>
						<div
							class="eden-progress__bar"
							:style="
								primaryState === 'downloading' && percent !== null
									? { width: `${percent}%` }
									: undefined
							"
						></div>
					</div>
					<RouterLink to="/downloads" class="eden-btn eden-btn--link">Подробнее</RouterLink>
				</div>
			</div>
		</section>

		<section class="eden-home__cards" aria-label="Сводка EdenWorld">
			<article class="eden-card eden-info-card">
				<button
					type="button"
					class="eden-info-card__head eden-server-players"
					title="Список игроков"
					@click="showPlayers()"
				>
					<span class="eden-icon-tile"><EdenIcon name="server" /></span>
					<span class="eden-info-card__copy">
						<small>Сервер EdenWorld</small>
						<strong aria-live="polite">{{ playersLabel ?? serverState }}</strong>
					</span>
					<span
						class="eden-status"
						:class="{
							'eden-status--success': serverOnline,
							'eden-status--error': serverFailed,
							'eden-status--pending': !serverOnline && !serverFailed,
						}"
						:aria-label="serverState"
					>
						<span class="eden-status-dot"></span>
					</span>
				</button>
				<div class="eden-info-card__links eden-server-tools">
					<span v-if="serverPing !== null">{{ serverPing }} мс ·</span>
					<button
						type="button"
						aria-label="Скопировать адрес сервера"
						title="Скопировать адрес сервера"
						@click="copyServerAddress"
					>
						<span role="status">{{ addressCopied ? 'Адрес скопирован' : serverAddress }}</span>
						<EdenIcon :name="addressCopied ? 'check' : 'copy'" :size="14" />
					</button>
					<button
						type="button"
						class="eden-server-tools__refresh"
						aria-label="Проверить статус сервера"
						title="Проверить статус сервера"
						:disabled="serverLoading"
						@click="refreshServer()"
					>
						<EdenIcon name="refresh" :size="14" :class="{ 'eden-spin': serverLoading }" />
					</button>
				</div>
			</article>

			<component
				:is="edenWorldInstance ? 'button' : 'article'"
				:type="edenWorldInstance ? 'button' : undefined"
				class="eden-card eden-info-card"
				:class="{ 'eden-card--interactive': edenWorldInstance }"
				@click="openInstance()"
			>
				<span class="eden-info-card__head">
					<span class="eden-icon-tile"><EdenIcon name="library" /></span>
					<span class="eden-info-card__copy">
						<small>Твоя сборка</small>
						<strong>{{
							edenWorldInstance?.name ??
							(listState === 'ready' ? 'Сборка не установлена' : launchStatus)
						}}</strong>
					</span>
				</span>
				<span class="eden-info-card__meta">
					<template v-if="edenWorldInstance">
						{{ edenWorldInstance.game_version
						}}<template v-if="loaderLabel"> · {{ loaderLabel }}</template> ·
						{{ instanceReady ? 'Готова к запуску' : 'Требует установки' }}
					</template>
					<template v-else-if="listState === 'ready'"
						>Официальный профиль появится после установки</template
					>
				</span>
			</component>

			<article class="eden-card eden-info-card">
				<span class="eden-info-card__head">
					<span class="eden-icon-tile"><EdenIcon name="users" /></span>
					<span class="eden-info-card__copy">
						<small>Сообщество</small>
						<strong>Встретимся в игре</strong>
					</span>
				</span>
				<span class="eden-info-card__links">
					<button type="button" @click="openProjectLink(EDENWORLD_TELEGRAM_URL)">Telegram</button>
					<span aria-hidden="true">·</span>
					<button type="button" @click="openProjectLink(EDENWORLD_DISCORD_URL)">Discord</button>
					<span aria-hidden="true">·</span>
					<button type="button" @click="openProjectLink(EDENSCORD_URL)">Edenscord</button>
				</span>
			</article>
		</section>

		<section class="eden-home__section" aria-labelledby="eden-life-title">
			<div class="eden-home__section-head">
				<h2 id="eden-life-title" class="eden-section-title">Жизнь EdenWorld</h2>
				<button
					type="button"
					class="eden-btn eden-btn--ghost"
					@click="openProjectLink(EDENWORLD_PROJECT_URL)"
				>
					Сайт проекта <EdenIcon name="external" :size="16" />
				</button>
			</div>
			<div class="eden-home__life">
				<button
					type="button"
					class="eden-card eden-card--interactive eden-life-card eden-life-card--media"
					@click="openProjectLink(EDENWORLD_PROJECT_URL)"
				>
					<span class="eden-life-card__media" aria-hidden="true"></span>
					<span class="eden-life-card__body">
						<span class="eden-eyebrow">Новости проекта</span>
						<strong>Новый день. Новые истории.</strong>
						<span>Новости, правила и события сервера публикуются на сайте EdenWorld.</span>
						<span class="eden-life-card__cta"
							>Открыть сайт <EdenIcon name="arrow" :size="18"
						/></span>
					</span>
				</button>
				<button
					type="button"
					class="eden-card eden-card--interactive eden-life-card"
					@click="openProjectLink(EDENWORLD_VOTE_URL)"
				>
					<span class="eden-life-card__body">
						<span class="eden-life-card__title-row">
							<span class="eden-icon-tile"><EdenIcon name="heart" /></span>
							<span>
								<span class="eden-eyebrow">Поддержать проект</span>
								<strong>Твой голос — часть мира</strong>
							</span>
						</span>
						<span>Помоги новым игрокам найти EdenWorld. Голосование займёт всего минуту.</span>
						<span class="eden-life-card__cta eden-life-card__cta--end">
							<EdenIcon name="arrow" :size="18" />
						</span>
					</span>
				</button>
			</div>
		</section>

		<section v-if="recentInstances.length > 0" class="eden-home__section">
			<div class="eden-home__section-head">
				<h2 class="eden-section-title">Продолжить</h2>
			</div>
			<Suspense>
				<RecentWorldsList :recent-instances="recentInstances" />
			</Suspense>
		</section>
	</div>
</template>

<style scoped lang="scss">
.eden-home {
	gap: 24px;
}

.eden-hero__play {
	min-width: 196px;
}

.eden-hero__play--running:disabled {
	color: var(--eden-success);
	background: var(--eden-surface-raised);
	border-color: var(--eden-border);
}

.eden-hero__more {
	border-color: var(--eden-border);
	color: var(--eden-text);
	background: var(--eden-surface-raised);

	&:hover {
		border-color: var(--eden-border-strong);
	}
}

.eden-hero__status {
	margin-left: 6px;
	color: var(--hero-text);

	&.eden-status--error {
		color: var(--hero-text);

		:deep(.eden-icon) {
			color: var(--eden-error);
		}
	}
}

.eden-hero__progress {
	display: flex;
	max-width: 420px;
	align-items: center;
	gap: 12px;
	margin-top: 16px;
}

.eden-spin {
	animation: eden-spin 1.2s linear infinite;
}

@keyframes eden-spin {
	to {
		transform: rotate(360deg);
	}
}

// ---------- Menu ----------

.eden-menu {
	display: flex;
	min-width: 220px;
	flex-direction: column;
	padding: 6px;

	button {
		display: flex;
		min-height: 38px;
		align-items: center;
		gap: 10px;
		padding: 0 12px;
		border: 0;
		border-radius: 8px;
		color: var(--eden-text);
		background: transparent;
		font: inherit;
		font-size: 13px;
		text-align: left;
		cursor: pointer;

		&:hover,
		&:focus-visible {
			outline: none;
			background: var(--eden-surface-raised);
		}
	}
}

.eden-menu button:disabled {
	opacity: 0.55;
	cursor: default;
}

.eden-menu__danger {
	color: var(--eden-error) !important;
}

// ---------- Info cards ----------

.eden-home__cards {
	display: grid;
	grid-template-columns: repeat(3, minmax(0, 1fr));
	gap: 22px;
}

.eden-info-card {
	display: flex;
	min-height: 116px;
	flex-direction: column;
	justify-content: space-between;
	gap: 18px;
	padding: 18px 18px 20px;
	font: inherit;
	text-align: left;
}

button.eden-info-card {
	cursor: pointer;
}

.eden-info-card__head {
	display: flex;
	align-items: flex-start;
	gap: 12px;

	.eden-status {
		margin: 8px 4px 0 auto;
	}
}

.eden-info-card__copy {
	display: flex;
	min-width: 0;
	flex-direction: column;
	gap: 6px;

	small {
		color: var(--eden-text-secondary);
		font-size: 12px;
	}

	strong {
		overflow: hidden;
		color: var(--eden-text);
		font-size: 17px;
		font-weight: 650;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
}

.eden-info-card__meta,
.eden-info-card__links {
	color: var(--eden-text-secondary);
	font-size: 12px;
}

.eden-info-card__links {
	display: flex;
	flex-wrap: wrap;
	align-items: center;
	gap: 6px;

	button {
		padding: 2px 0;
		border: 0;
		color: var(--eden-text-secondary);
		background: transparent;
		font: inherit;
		cursor: pointer;

		&:hover {
			color: var(--eden-accent-text);
			text-decoration: underline;
			text-underline-offset: 3px;
		}

		&:focus-visible {
			border-radius: 4px;
			outline: 2px solid var(--eden-focus);
			outline-offset: 2px;
		}
	}
}

.eden-server-players {
	padding: 0;
	border: 0;
	color: inherit;
	background: transparent;
	font: inherit;
	text-align: left;
	cursor: pointer;

	&:focus-visible {
		border-radius: 6px;
		outline: 2px solid var(--eden-focus);
		outline-offset: 3px;
	}
}

.eden-server-tools button {
	display: inline-flex;
	min-height: 24px;
	align-items: center;
	gap: 5px;
}

.eden-server-tools__refresh {
	min-width: 24px;
	justify-content: center;
	margin-left: auto;
}

// ---------- Sections ----------

.eden-home__section {
	display: flex;
	flex-direction: column;
	gap: 14px;
	margin-top: 6px;
}

.eden-home__section-head {
	display: flex;
	align-items: center;
	justify-content: space-between;
	gap: 12px;
}

.eden-home__life {
	display: grid;
	grid-template-columns: repeat(2, minmax(0, 1fr));
	gap: 16px;
}

.eden-life-card {
	display: flex;
	min-height: 162px;
	overflow: hidden;
	padding: 0;
	font: inherit;
	text-align: left;
}

.eden-life-card__media {
	width: 176px;
	flex: 0 0 auto;
	background: var(--eden-hero-image) 60% 50% / cover no-repeat;
}

.eden-life-card__body {
	display: flex;
	min-width: 0;
	flex: 1;
	flex-direction: column;
	gap: 10px;
	padding: 22px 22px 20px;
	color: var(--eden-text-secondary);
	font-size: 13px;
	line-height: 1.6;

	strong {
		color: var(--eden-text);
		font-size: 20px;
		font-weight: 650;
		line-height: 1.3;
	}
}

.eden-life-card__title-row {
	display: flex;
	align-items: center;
	gap: 16px;

	> span:last-child {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}
}

.eden-life-card__cta {
	display: flex;
	align-items: center;
	justify-content: space-between;
	margin-top: auto;
	color: var(--eden-accent-text);
	font-size: 12px;
	font-weight: 650;
}

.eden-life-card__cta--end {
	justify-content: flex-end;
}

// ---------- Responsive ----------

@media (max-width: 1279px) {
	.eden-home__cards {
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 16px;
	}

	.eden-home__life {
		grid-template-columns: 1fr;
	}
}

@media (max-width: 1099px) {
	.eden-hero,
	.eden-hero__content {
		min-height: 290px;
	}

	.eden-hero__content {
		padding: 26px 24px;
	}

	.eden-hero__lead {
		font-size: 14px;
	}

	.eden-life-card__media {
		width: 132px;
	}
}

@media (prefers-reduced-motion: reduce) {
	.eden-spin {
		animation: none;
	}
}
</style>
