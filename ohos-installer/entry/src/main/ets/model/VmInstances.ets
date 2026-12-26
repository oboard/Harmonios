import { fileIo as fs } from '@kit.CoreFileKit';
import { DEFAULT_DEVICE_MODEL, findDevicePreset } from './DevicePresets';

export type VmOsType = 'ios' | 'ipados' | 'watch' | 'tvos' | 'homeview';

export function isTvGuest(osType: VmOsType): boolean {
  return osType === 'tvos' || osType === 'homeview';
}

export interface VmInstance {
  id: string;
  name: string;
  osType: VmOsType;
  deviceModel: string;
  ipswVersion: string;
  ipswBuild: string;
  rootDir: string; // 'ios-root' for initial/legacy sandbox, or 'vms/<id>/ios-root'
  baseRootKey?: string;
  overlayDir?: string;
  installed: boolean;
  createdAt: number;
}

export interface VmRegistry {
  activeId: string;
  instances: VmInstance[];
}

interface LegacyVmInstance {
  id?: string;
  name?: string;
  osType?: string;
  deviceModel?: string;
  ipswVersion?: string;
  ipswBuild?: string;
  rootDir?: string;
  baseRootKey?: string;
  overlayDir?: string;
  isPrimary?: boolean;
  installed?: boolean;
  createdAt?: number;
}

interface LegacyVmRegistry {
  activeId?: string;
  primaryId?: string;
  instances?: LegacyVmInstance[];
}

const REGISTRY_FILENAME = 'vm_instances.json';

function registryPath(filesDir: string): string {
  return `${filesDir}/${REGISTRY_FILENAME}`;
}

export function defaultVmNameForOs(osType: VmOsType): string {
  if (osType === 'tvos') return 'Apple TV 4K';
  if (osType === 'homeview') return 'Apple HomeView';
  if (osType === 'watch') return 'Apple Watch';
  if (osType === 'ipados') return 'iPad';
  return 'iPhone';
}

export function resolveVmRootDir(vm: VmInstance): string {
  const raw = (vm.rootDir ?? '').trim();
  if (raw.length === 0 || raw === 'ios-root') {
    return 'ios-root';
  }
  return raw;
}

export function createDefaultVm(deviceModel: string = DEFAULT_DEVICE_MODEL): VmInstance {
  const model = deviceModel && deviceModel.trim().length > 0 ? deviceModel.trim() : DEFAULT_DEVICE_MODEL;
  const now = Date.now();
  return {
    id: `ios-${now.toString(36)}`,
    name: defaultVmNameForOs('ios'),
    osType: 'ios',
    deviceModel: model,
    ipswVersion: '27.3',
    ipswBuild: '24C69',
    rootDir: 'ios-root',
    baseRootKey: 'ios-27.3-24C69',
    overlayDir: '',
    installed: false,
    createdAt: now
  };
}

export function createDefaultVmRegistry(deviceModel: string = DEFAULT_DEVICE_MODEL): VmRegistry {
  const firstVm = createDefaultVm(deviceModel);
  return {
    activeId: firstVm.id,
    instances: [firstVm]
  };
}

interface NormalizedRegistryResult {
  registry: VmRegistry;
  migrated: boolean;
}

function normalizeRegistry(raw: LegacyVmRegistry, defaultModel: string): NormalizedRegistryResult {
  const list = Array.isArray(raw.instances) ? raw.instances.slice() : [];
  if (list.length === 0) {
    return {
      registry: createDefaultVmRegistry(defaultModel),
      migrated: true
    };
  }
  let migrated = typeof raw.primaryId === 'string';
  const normalized: VmInstance[] = list.map((vm: LegacyVmInstance, index: number): VmInstance => {
    const osType: VmOsType = vm.osType === 'tvos' || vm.osType === 'homeview' ||
      vm.osType === 'watch' || vm.osType === 'ipados' ? vm.osType : 'ios';
    const id = typeof vm.id === 'string' && vm.id.trim().length > 0
      ? vm.id.trim()
      : `${osType}-${(Date.now() + index).toString(36)}`;
    if (id !== vm.id) {
      migrated = true;
    }
    const rawName = typeof vm.name === 'string' ? vm.name.trim() : '';
    let name = rawName;
    if (name.length === 0 || name === '主模拟器') {
      name = defaultVmNameForOs(osType);
      migrated = true;
    }
    const rawRoot = typeof vm.rootDir === 'string' ? vm.rootDir.trim() : '';
    let rootDir: string;
    if (rawRoot === '' || rawRoot === 'ios-root') {
      rootDir = 'ios-root';
      if (rawRoot !== 'ios-root') {
        migrated = true;
      }
    } else {
      rootDir = rawRoot;
    }
    if (vm.isPrimary !== undefined) {
      migrated = true;
    }
    const deviceModel = osType === 'tvos' ? 'AppleTV14,1' :
      osType === 'homeview' ? 'HomeAccessory17,1' :
      typeof vm.deviceModel === 'string' && vm.deviceModel.trim().length > 0
      ? vm.deviceModel.trim()
      : (osType === 'watch' ? 'Watch7,1' : (osType === 'ipados' ? 'iPad16,1' : defaultModel));
    return {
      id: id,
      name: name,
      osType: osType,
      deviceModel: deviceModel,
      ipswVersion: isTvGuest(osType) ? (vm.ipswVersion || '') : vm.ipswVersion || (osType === 'watch' ? '27.2' : '27.3'),
      ipswBuild: isTvGuest(osType) ? (vm.ipswBuild || '') : vm.ipswBuild || (osType === 'watch' ? '24S118' : '24C69'),
      rootDir: rootDir,
      baseRootKey: vm.baseRootKey,
      overlayDir: vm.overlayDir,
      installed: vm.installed === true,
      createdAt: typeof vm.createdAt === 'number' ? vm.createdAt : Date.now()
    };
  });
  const activeId = typeof raw.activeId === 'string' && normalized.some((v: VmInstance) => v.id === raw.activeId)
    ? raw.activeId
    : normalized[0].id;
  if (activeId !== raw.activeId) {
    migrated = true;
  }
  return {
    registry: {
      activeId: activeId,
      instances: normalized
    },
    migrated: migrated
  };
}

export function loadVmRegistry(filesDir: string, defaultModel: string = DEFAULT_DEVICE_MODEL): VmRegistry {
  if (!filesDir) {
    return createDefaultVmRegistry(defaultModel);
  }
  try {
    const path = registryPath(filesDir);
    if (!fs.accessSync(path)) {
      return createDefaultVmRegistry(defaultModel);
    }
    const text = fs.readTextSync(path);
    const parsed = JSON.parse(text) as LegacyVmRegistry;
    const result = normalizeRegistry(parsed, defaultModel);
    if (result.migrated) {
      saveVmRegistry(filesDir, result.registry);
    }
    return result.registry;
  } catch (_) {
    return createDefaultVmRegistry(defaultModel);
  }
}

export function saveVmRegistry(filesDir: string, registry: VmRegistry): void {
  if (!filesDir) {
    return;
  }
  try {
    if (!fs.accessSync(filesDir)) {
      fs.mkdirSync(filesDir, true);
    }
    const path = registryPath(filesDir);
    const file = fs.openSync(
      path,
      fs.OpenMode.CREATE | fs.OpenMode.TRUNC | fs.OpenMode.WRITE_ONLY
    );
    try {
      fs.writeSync(file.fd, JSON.stringify(registry, null, 2));
    } finally {
      fs.closeSync(file);
    }
  } catch (_) {
    // Best-effort persistence
  }
}

export function getActiveVm(registry: VmRegistry): VmInstance {
  const found = registry.instances.find((vm: VmInstance) => vm.id === registry.activeId);
  return found ?? registry.instances[0];
}

export function syncActiveVmVersion(
  registry: VmRegistry,
  osVersion?: string,
  osBuild?: string
): VmRegistry | undefined {
  const ver = (osVersion ?? '').trim();
  const build = (osBuild ?? '').trim();
  if (!ver && !build) {
    return undefined;
  }
  let changed = false;
  const instances = registry.instances.map((vm: VmInstance): VmInstance => {
    if (vm.id !== registry.activeId) {
      return vm;
    }
    const nextVer = ver || vm.ipswVersion;
    const nextBuild = build || vm.ipswBuild;
    const nextKey = nextVer && nextBuild ? `${vm.osType}-${nextVer}-${nextBuild}` : vm.baseRootKey;
    if (nextVer === vm.ipswVersion && nextBuild === vm.ipswBuild && nextKey === vm.baseRootKey) {
      return vm;
    }
    changed = true;
    return {
      id: vm.id,
      name: vm.name,
      osType: vm.osType,
      deviceModel: vm.deviceModel,
      ipswVersion: nextVer,
      ipswBuild: nextBuild,
      rootDir: vm.rootDir,
      baseRootKey: nextKey,
      overlayDir: vm.overlayDir,
      installed: vm.installed,
      createdAt: vm.createdAt
    };
  });
  if (!changed) {
    return undefined;
  }
  return {
    activeId: registry.activeId,
    instances: instances
  };
}

export function orderedVmInstances(registry: VmRegistry): VmInstance[] {
  return registry.instances.slice().sort((a: VmInstance, b: VmInstance) => a.createdAt - b.createdAt);
}

export function addVmInstance(
  registry: VmRegistry,
  name: string,
  osType: VmOsType,
  deviceModel: string,
  ipswVersion: string,
  ipswBuild: string
): VmRegistry {
  const slug = `${osType}-${Date.now().toString(36)}`;
  const trimmedName = name.trim().length > 0
    ? name.trim()
    : findDevicePreset(deviceModel).name;
  const baseKey = `${osType}-${ipswVersion}-${ipswBuild}`;
  const instance: VmInstance = {
    id: slug,
    name: trimmedName,
    osType: osType,
    deviceModel: deviceModel,
    ipswVersion: ipswVersion,
    ipswBuild: ipswBuild,
    rootDir: `vms/${slug}/ios-root`,
    baseRootKey: baseKey,
    overlayDir: '',
    installed: false,
    createdAt: Date.now()
  };
  return {
    activeId: instance.id,
    instances: registry.instances.concat([instance])
  };
}

export function setActiveVm(registry: VmRegistry, id: string): VmRegistry {
  if (!registry.instances.some((vm: VmInstance) => vm.id === id)) {
    return registry;
  }
  return {
    activeId: id,
    instances: registry.instances.slice()
  };
}

export function markVmInstalled(
  registry: VmRegistry,
  id: string,
  installed: boolean
): VmRegistry | undefined {
  let changed = false;
  const instances = registry.instances.map((vm: VmInstance): VmInstance => {
    if (vm.id !== id || vm.installed === installed) {
      return vm;
    }
    changed = true;
    return {
      id: vm.id,
      name: vm.name,
      osType: vm.osType,
      deviceModel: vm.deviceModel,
      ipswVersion: vm.ipswVersion,
      ipswBuild: vm.ipswBuild,
      rootDir: vm.rootDir,
      baseRootKey: vm.baseRootKey,
      overlayDir: vm.overlayDir,
      installed: installed,
      createdAt: vm.createdAt
    };
  });
  if (!changed) {
    return undefined;
  }
  return {
    activeId: registry.activeId,
    instances: instances
  };
}

export function renameVmInstance(
  registry: VmRegistry,
  id: string,
  newName: string
): VmRegistry | undefined {
  const trimmed = newName.trim();
  if (!trimmed) {
    return undefined;
  }
  let changed = false;
  const instances = registry.instances.map((vm: VmInstance): VmInstance => {
    if (vm.id !== id || vm.name === trimmed) {
      return vm;
    }
    changed = true;
    return {
      id: vm.id,
      name: trimmed,
      osType: vm.osType,
      deviceModel: vm.deviceModel,
      ipswVersion: vm.ipswVersion,
      ipswBuild: vm.ipswBuild,
      rootDir: vm.rootDir,
      baseRootKey: vm.baseRootKey,
      overlayDir: vm.overlayDir,
      installed: vm.installed,
      createdAt: vm.createdAt
    };
  });
  if (!changed) {
    return undefined;
  }
  return {
    activeId: registry.activeId,
    instances: instances
  };
}

export function updateVmDeviceModel(registry: VmRegistry, id: string, deviceModel: string): VmRegistry {
  if (!registry.instances.some((vm: VmInstance) => vm.id === id)) {
    return registry;
  }
  return {
    activeId: registry.activeId,
    instances: registry.instances.map((vm: VmInstance): VmInstance => ({
      id: vm.id,
      name: vm.name,
      osType: vm.osType,
      deviceModel: vm.id === id ? deviceModel : vm.deviceModel,
      ipswVersion: vm.ipswVersion,
      ipswBuild: vm.ipswBuild,
      rootDir: vm.rootDir,
      baseRootKey: vm.baseRootKey,
      overlayDir: vm.overlayDir,
      installed: vm.installed,
      createdAt: vm.createdAt
    }))
  };
}

export function removeVmInstance(registry: VmRegistry, id: string): VmRegistry {
  if (registry.instances.length <= 1) {
    return registry;
  }
  const remaining = registry.instances.filter((vm: VmInstance) => vm.id !== id);
  if (remaining.length === registry.instances.length || remaining.length === 0) {
    return registry;
  }
  const nextActive = registry.activeId === id ? remaining[0].id : registry.activeId;
  return {
    activeId: nextActive,
    instances: remaining
  };
}

export function vmOsDisplayName(osType: VmOsType): string {
  if (osType === 'tvos') return 'tvOS';
  if (osType === 'homeview') return 'HomeView';
  if (osType === 'watch') return 'watchOS';
  if (osType === 'ipados') return 'iPadOS';
  return 'iOS';
}

export function vmRootLabel(vm: VmInstance): string {
  return resolveVmRootDir(vm);
}
