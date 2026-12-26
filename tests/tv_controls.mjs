import assert from 'node:assert/strict';
import test from 'node:test';
import { TvClickpad, remoteKey, panelFrame, zoomPanel, selectOutput, TV_HOME, TV_PLAY, TV_BACK } from '../harmonios/src/main/ets/model/TvControls.ts';

test('one HID press per gesture, cancellation suppresses release', () => {
  const pad = new TvClickpad();
  for (const [x,y,ms,code] of [[1,2,20,0x70028],[2,3,500,TV_HOME],[21,1,800,0x7004f],
    [-21,2,20,0x70050],[1,30,20,0x70051],[0,-22,20,0x70052]]) {
    pad.begin(50, 50, 10);
    assert.equal(pad.release(50+x,50+y,10+ms),code);
    assert.equal(pad.release(50+x,50+y,10+ms),0);
  }
  pad.begin(0,0,0);
  pad.cancel();
  assert.equal(pad.release(0,0,1000),0);
});

test('keyboard, remote center and consumer controls', () => {
  assert.deepEqual([2012,2013,2014,2015].map(remoteKey),[0x70052,0x70051,0x70050,0x7004f]);
  for (const code of [2016,2054,2119]) assert.equal(remoteKey(code),0x70028);
  assert.deepEqual([2070,2081,2050,10,99].map(remoteKey),[TV_BACK,TV_HOME,TV_PLAY,TV_PLAY,0]);
});

test('panel stays inside portrait or landscape, zoom keeps its focus and clamps pan', () => {
  const f = panelFrame(400,800,16/9,1,0,0);
  assert.deepEqual(f,{width:400,height:225,x:0,y:0,zoom:1});
  assert.equal(zoomPanel(f,400,800,2,40,0,40,0).x,-40);
  const far = zoomPanel(f,400,800,10,0,0,2000,2000);
  assert.deepEqual([far.zoom,far.x,far.y],[4,600,50]);
  const fit = zoomPanel(far,400,800,0.1,0,0,0,0);
  assert.equal(fit.zoom,1);
  assert.equal(Math.abs(fit.x)+Math.abs(fit.y),0);
  assert.equal(panelFrame(900,500,1,1,0,0).width,500);
});

test('independent wired or wireless display, no mirror loop or stale destination', () => {
  const make = (id,sourceMode,alive=true) => ({id,sourceMode,alive,refreshRate:60});
  const base = [make(0,1),make(1,2),make(2,3,false),make(3,0)];
  assert.equal(selectOutput(base,0,-1),undefined);
  const all = [...base,make(4,3),make(5,4)];
  assert.equal(selectOutput(all,0,-1).id,4);
  assert.equal(selectOutput(all,0,5).id,5);
  assert.equal(selectOutput(all.slice(0,-1),0,5).id,4);
  assert.equal(selectOutput([make(1,undefined)],0,-1).id,1);
});
