import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { setImmediate as tick } from 'node:timers/promises';
import test from 'node:test';
import { selectOutput } from '../harmonios/src/main/ets/model/TvControls.ts';

// Test plain model logic without loading the device SDK. Only replace module
// bindings, supplying the same callbacks used by the actual stage and file APIs.
function model(path, bindings, exports) {
  const source = readFileSync(new URL(path, import.meta.url), 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
  const body = stripTypeScriptTypes(source);
  return Function(...Object.keys(bindings), body + '\nreturn {' + exports + '};')(...Object.values(bindings));
}

test('VM registry preserves guest type, isolated root and firmware from the active device', () => {
  const dir = '../ohos-installer/entry/src/main/ets/model/';
  const presets = model(dir+'DevicePresets.ets', {}, 'DEFAULT_DEVICE_MODEL,findDevicePreset');
  let json = '';
  const fs = {accessSync: () => true, readTextSync: () => json};
  const vm = model(dir+'VmInstances.ets', { ...presets, fs },
    'createDefaultVmRegistry,addVmInstance,loadVmRegistry,syncActiveVmVersion,getActiveVm');
  let registry = vm.createDefaultVmRegistry();
  for (const [os, modelName] of [['tvos','AppleTV14,1'],['homeview','HomeAccessory17,1']]) {
    registry = vm.addVmInstance(registry, '', os, modelName, '', '');
    json = JSON.stringify(registry);
    registry = vm.loadVmRegistry('test');
    const guest = vm.getActiveVm(registry);
    assert.equal(guest.osType, os);
    assert.equal(guest.deviceModel, modelName);
    assert.equal(guest.ipswBuild, '');
    assert.equal(guest.rootDir, 'vms/'+guest.id+'/ios-root');
    registry = vm.syncActiveVmVersion(registry, 'version', os+'Build');
    assert.equal(vm.getActiveVm(registry).ipswBuild, os+'Build');
  }
  assert.equal(new Set(registry.instances.map(v=>v.rootDir)).size,3);
  assert.equal(registry.instances[1].ipswBuild, 'tvosBuild');
});

function outputFixture(t, ready = true) {
  const events = new Map();
  const screens = [{id:0, alive:true, sourceMode:1}, {id:7, alive:true, sourceMode:3, refreshRate:50}];
  const display = {
    getDefaultDisplaySync: () => screens[0],
    getAllDisplays: async () => screens,
    on: (name, cb) => events.set(name, cb),
    off: name => events.delete(name)
  };
  const {tvOutput: out} = model('../harmonios/src/main/ets/model/TvOutput.ets',
    {selectOutput,display},'tvOutput');
  const launches=[], actions=[], status=[];
  const ctx = {abilityInfo: {bundleName:'fixture'}, startAbility: async (want, options) =>
    launches.push([want.parameters.tvToken, options.displayId])};
  out.start(ctx, key=>actions.push(key), surface=>{actions.push(surface.id); return true;},
    ()=>actions.push('local'), (...state)=>status.push(state));
  if (ready) out.allowPresentation();
  t.after(()=>out.dispose());
  return {out, events, screens, launches, actions, status};
}
const surface = {id:'external', width:1920, height:1080, density:1};

test('hot unplug restores the phone and rejects obsolete surfaces and keys', async t => {
  const {out,events,screens,launches,actions,status} = outputFixture(t);
  await tick();
  const [token,id] = launches[0];
  assert.equal(id,7);
  assert.equal(out.refresh,50);
  assert.ok(out.register(token,id,()=>actions.push('closed')));
  out.present(token,surface);
  out.key(token,42);
  screens.pop();
  events.get('remove')(7);
  out.present(token,surface);
  out.key(token,88);
  await tick();
  assert.deepEqual(actions,['external',42,'local','closed']);
  assert.deepEqual(status.at(-1),[false,false,'']);
});

test('manual local selection survives rescan, background cancels pending launch', async t => {
  const {out,events,launches,actions} = outputFixture(t);
  await tick();
  out.toggle();
  events.get('change')(7);
  await tick();
  assert.equal(launches.length,1);
  out.toggle();
  await tick();
  const [token,id] = launches[1];
  out.setActive(false);
  assert.equal(out.register(token,id,()=>{}),false);
  out.present(token,surface);
  assert.ok(!actions.includes('external'));
  out.dispose();
  assert.equal(events.size,0);
});

test('an output launched on the wrong display never takes the local surface', async t => {
  const {out,launches,status} = outputFixture(t);
  await tick();
  assert.equal(out.register(launches[0][0],0,()=>{}),false);
  assert.equal(status.at(-1)[1],false);
  assert.ok(status.at(-1)[2].length > 0);
});

test('a preconnected display supplies its rate before the runtime can accept video', async t => {
  const {out, launches} = outputFixture(t, false);
  await tick();
  assert.equal(out.refresh, 50);
  assert.deepEqual(launches, []);
  out.allowPresentation();
  out.allowPresentation();
  await tick();
  assert.equal(launches.length, 1);
});
