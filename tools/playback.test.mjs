// Run with Node 24. Exercise the actual ArkTS coordinator without platform kits
// or a periodic timer: the track boundary must arrive as an event.
import assert from 'node:assert/strict';
import { stripTypeScriptTypes } from 'node:module';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

function load(name, symbols, result) {
  const raw = readFileSync(new URL('../entry/src/main/ets/model/' + name + '.ets', import.meta.url), 'utf8');
  const js = stripTypeScriptTypes(raw.replace(/^import .*;$/gm, '').replace(/^export /gm, ''),
    { mode: 'transform' });
  return Function(...Object.keys(symbols), js + '\nreturn ' + result)(...Object.values(symbols));
}

const lyricsModule = load('Lyrics', {}, '{currentLine, Line}');

test('new track, format and natural boundaries arrive without a tick interval or cover', async () => {
  let state = { generation: 0, track: 0, outputRate: 0, running: 0 };
  let changed;
  const native = {
    setResolver: (_, notify) => { changed = notify; },
    snapshot: () => ({ ...state }),
    play: (generation, _, track) => { state = {generation, track, outputRate: 0, running: 1}; },
    command: kind => {
      if (kind === 3 || kind === 2) {
        state.track = 1 - state.track;
        state.outputRate = 0;
      }
    },
    clearResolver() {}
  };
  class TrackDetails {
    constructor(track) { this.title = track.title; this.lyrics = []; }
  }
  const pending = [];
  const { playback, Command } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace() {} }, SavedPlace: class {}, widget: { init() {}, show() {} },
    Route: class { start() {} update() {} stop() {} },
    native, TrackDetails, setInterval: () => -1, clearInterval: () => {},
    readDetails: () => new Promise(resolve => pending.push(resolve))
  }, '{playback, Command}');
  const tracks = [{title: 'A'}, {title: 'B'}];
  const output = [];
  playback.init({});
  playback.prepareSession = async () => {};
  playback.observe((s, d) => output.push([d?.title, s.outputRate]));
  await playback.play({tracks}, tracks[0]);
  state.outputRate = 44100;
  changed();
  assert.deepEqual(output.at(-1), ['A', 44100]);
  playback.command(Command.Next);
  assert.deepEqual(output.at(-1), ['B', 0]);
  state.outputRate = 96000;
  changed();
  assert.deepEqual(output.at(-1), ['B', 96000]);
  playback.command(Command.Previous);
  assert.deepEqual(output.at(-1), ['A', 0]);
  // Same generation, same index as the first click. Only request 2 is current.
  pending[2]({ title: 'current A', lyrics: [] });
  pending[0]({ title: 'stale A', lyrics: [] });
  pending[1]({ title: 'stale B', lyrics: [] });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(output.at(-1), ['current A', 0]);
  assert.ok(output.every(([name]) => !name?.startsWith('stale')));
  state.track = 1;
  state.outputRate = 192000;
  changed();
  assert.deepEqual(output.at(-1), ['B', 192000]);
  state.track = 0;
  pending[3]({title: 'late B', lyrics: []});
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(output.every(([name]) => name !== 'late B'));
  changed();
  assert.deepEqual(output.at(-1), ['A', 192000]);
  playback.destroy();
});

test('LRC offset, centiseconds, bilingual lines and backwards seeks', () => {
  const { parseLrc, currentLine } = load('Lyrics', {}, '{parseLrc, currentLine}');
  // A negative offset makes the lyrics appear later.
  const lines = parseLrc('[offset:-30]\n[00:03.04][00:01.20]hello\n[00:01.20]你好');
  assert.deepEqual(lines.map(l => l.time), [1230,3070]);
  assert.equal(lines[0].text, 'hello\n你好');
  assert.deepEqual([1229,1230,3070,2020].map(t => currentLine(lines, t)), [-1,0,1,0]);
  assert.deepEqual(parseLrc('[offset:+500]\n[00:02.00]x').map(l => l.time), [1500]);
});

test('LRC timestamps without text end the previous line', () => {
  const { parseLrc, currentLine } = load('Lyrics', {}, '{parseLrc, currentLine}');
  const lines = parseLrc('[ar:someone]\n[00:01.00]verse\n[00:04.00]\n[00:09.00]chorus\n[00:09.00]\n[00:12.00][00:12.00]');
  assert.deepEqual(lines.map(l => [l.time, l.text]), [[1000,'verse'],[4000,''],[9000,'chorus'],[12000,'']]);
  assert.equal(currentLine(lines, 5000), 1);
  assert.equal(lines[currentLine(lines, 5000)].text, '');
});

test('one-tap lyric alignment uses live track time and preserves the original LRC', () => {
  const { parseLrc, currentLine, linePosition } = load('Lyrics', {}, '{parseLrc,currentLine,linePosition}');
  const state = { generation: 2, track: 3, outputRate: 96000, positionMs: 2350.4 };
  const { playback, streamEffectLabel } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace() {} }, SavedPlace: class {}, widget: { init() {}, show() {} },
    Route: class {}, native: { snapshot: () => state }
  }, '{playback,streamEffectLabel}');
  const lines = parseLrc('[offset:50]\n[00:01.00]first\n[00:03.00]second');
  const displayed = { ...state, positionMs: 2210 };
  const shift = playback.lyricOffsetForTap(displayed, lines[1].time);
  assert.equal(shift, -600);
  assert.equal(currentLine(lines, 2349, shift), 0);
  assert.equal(currentLine(lines, 2350, shift), 1);
  assert.equal(linePosition(lines[0], shift, 5000), 350);
  assert.equal(linePosition(lines[0], -3000, 5000), 0);
  assert.equal(linePosition(lines[1], 500, 3200), 3200);
  assert.equal(currentLine(lines, 2350, 0), 0);
  assert.deepEqual(lines.map(l => l.time), [950,2950]);
  state.positionMs = 3850;
  assert.equal(playback.lyricOffsetForTap(displayed, lines[1].time), 900);
  state.track++;
  assert.equal(playback.lyricOffsetForTap(displayed, lines[1].time), undefined);
  state.track--;
  state.generation++;
  assert.equal(playback.lyricOffsetForTap(displayed, lines[1].time), undefined);
  assert.deepEqual([0,1,2,42].map(streamEffectLabel),
    ['流音效未确认','流音效已关闭','流音效为系统默认','流音效未确认']);
});

test('only the matched stream can name the route, including late USB and Bluetooth switches', async () => {
  const replies = [];
  let notify;
  let name = '';
  const manager = {
    on: (_, fn) => { notify = fn; },
    off: () => {},
    getCurrentAudioRendererInfoArray: () => new Promise(resolve => replies.push(resolve))
  };
  const audio = {
    DeviceType: {SPEAKER:2, USB_DEVICE:25, BLUETOOTH_A2DP:8},
    getAudioManager: () => ({getStreamManager: () => manager})
  };
  const item = (streamId, deviceType) => ({streamId,deviceDescriptors:[{deviceType,sampleRates:[44100,96000]}]});
  const route = load('Route',{audio,AppStorage:{setOrCreate: (_, v) => { name=v; }}},'new Route()');
  route.start();
  route.update(11);
  route.update(22);
  replies[1]([item(11,2),item(22,25)]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(name,'USB 音频');
  replies[0]([item(11,2)]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(name,'USB 音频');
  notify([item(22,8)]);
  assert.equal(name,'蓝牙 · A2DP');
  notify([item(22,2)]);
  assert.equal(name,'手机扬声器');
  route.stop();
  assert.equal(name,'');
});

test('PCM trace remains visible without band levels, then settles on pause and stops in the background', async () => {
  const trace = load('Trace',{},'trace');
  const signal = Float32Array.from({length:512}, (_,i) => Math.sin(2*Math.PI*i/107)*0.21);
  assert.ok(trace(new Float32Array(512)).every(n=>n===0));
  const src = readFileSync(new URL('../entry/src/main/ets/pages/Pulse.ets',import.meta.url),'utf8');
  const plain = src.slice(src.indexOf('export struct'),src.indexOf('  build()'))
    .replace('export struct Pulse', 'class Pulse')
    .replace(/@Prop @Watch\('[a-zA-Z]+'\) /g,'').replace(/@State /g,'').replace(/@Prop /g,'').replace(/@Component(Inactive|Active)/g,'')+'}';
  const js = stripTypeScriptTypes(plain, {mode:'transform'});
  const heights = [];
  const commands = [];
  const mocks = {
    trace, setInterval:()=>42,clearInterval:()=>{},
    native:{command:(_,on)=>commands.push(on),visual:()=>({pcm:signal,rate:44100,bands:[0,0,0,0]})},
    AppStorage:{setOrCreate(){}}, RenderingContextSettings:class {},
    CanvasRenderingContext2D:class {
      width=320; height=50;
      createLinearGradient(){return {addColorStop(){}};}
      clearRect(){} beginPath(){} moveTo(){} stroke(){}
      quadraticCurveTo(x1,y1,x2,y2){heights.push(y1,y2);}
    }
  };
  const pulse=Function(...Object.keys(mocks),js+'; return new Pulse()')(...Object.values(mocks));
  Object.assign(pulse,{ready:true,playing:true,motionAllowed:true,tint:'#FFDD99'});
  pulse.sync();
  assert.equal(commands.at(-1),1);
  pulse.sample();
  assert.equal(pulse.fallback,1);
  for (let i=0;i<8;i++){pulse.lastSample=Date.now();pulse.frame();}
  assert.ok(Math.max(...heights)-Math.min(...heights)>10);
  pulse.playing=false;
  pulse.sync();
  for(let i=0;i<24;i++) pulse.frame();
  assert.equal(pulse.timer,-1);
  assert.ok(pulse.points.every(v=>v===0));
  pulse.playing=true;
  pulse.sync();
  pulse.suspendView();
  assert.equal(commands.at(-1),0);
  assert.equal(pulse.timer,-1);
});

test('chain badges never infer Bluetooth encoders or PCM precision from capabilities', () => {
  const audio = { DeviceType: { BLUETOOTH_SCO: 90, BLUETOOTH_A2DP: 91, USB_HEADSET: 92 }};
  const { routeBadge, pcmBadge, deviceLabel } = load('Route', {audio}, '{routeBadge, pcmBadge, deviceLabel}');
  assert.deepEqual([90,91,92,98].map(t => routeBadge(deviceLabel(t))), ['SCO','A2DP','USB','未报告']);
  assert.equal(routeBadge('蓝牙 · A2DP + USB 音频'), '多设备');
  assert.deepEqual([0,1,2,3,4,9].map(pcmBadge),['—','PCM16','PCM24','PCM32','F32','—']);
});

test('AVSession supports precisely the three player modes, controls and reports Rust state', async () => {
  const LoopMode = {LOOP_MODE_SEQUENCE:0,LOOP_MODE_SINGLE:1,LOOP_MODE_LIST:2,LOOP_MODE_SHUFFLE:3};
  const callbacks = new Map();
  const requests = [], modes = [], pushed = [];
  const session = {
    on:(key,cb)=>callbacks.set(key,cb),
    setSupportedLoopModes: async v=>modes.push(...v),
    setLaunchAbility:async()=>{}, setMediaCenterControlType:async()=>{}, activate:async()=>{},
    setAVPlaybackState: async v=>pushed.push(v.loopMode),
    setAVMetadata: async v=>lines.push(v.singleLyricText),
    enableDesktopLyric: async v=>{ desktop = v; }
  };
  const lines = [];
  let desktop = false;
  const avSession = {LoopMode, PlaybackState:{PLAYBACK_STATE_PLAY:1},createAVSession: async()=>session,
    isDesktopLyricSupported: async()=>true};
  const { currentLine, Line } = load('Lyrics', {}, '{currentLine, Line}');
  const wantAgent = {OperationType:{},WantAgentFlags:{}, getWantAgent:async()=>({})};
  const {playback, nextMode, modeName} = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace() {} }, SavedPlace: class {}, widget: { init() {}, show() {} },
    avSession, wantAgent, Route: class {}, hilog: {warn() {}, error() {}}
  }, '{playback, nextMode, modeName}');
  playback.context={abilityInfo:{}};
  playback.command=(kind,mode)=>requests.push([kind,mode]);
  await playback.createSession();
  assert.equal(desktop, true);
  assert.deepEqual(modes,[0,3,1]);
  assert.deepEqual(modes.map(modeName),['顺序播放','随机播放','单曲重复']);
  assert.deepEqual(modes.map(nextMode),[3,1,0]);
  for(const m of [0,3,1,2,4]) callbacks.get('setLoopMode')(m);
  assert.deepEqual(requests,[[5,0],[5,3],[5,1]]);
  playback.details={title:'local', lyrics:[new Line(0,'one'), new Line(500,'two')]};
  for (const mode of modes) playback.publish('1/7',{playing:1,positionMs:13,durationMs:1000,mode});
  assert.deepEqual(pushed,modes);
  // The current line follows the position, and is pushed when it changes.
  playback.publish('1/7',{playing:1,positionMs:600,durationMs:1000,mode:1});
  assert.deepEqual(lines,['one','two']);
});

test('a failed background task request is retried, not recorded as running', async () => {
  let now = 1000;
  const calls = [];
  let fail = true;
  const backgroundTaskManager = {
    BackgroundMode: {AUDIO_PLAYBACK: 2},
    startBackgroundRunning: async () => { calls.push('start'); if (fail) { throw new Error('denied'); } },
    stopBackgroundRunning: async () => { calls.push('stop'); }
  };
  const state = {generation: 1, track: 0, running: 1, playIntent: 1, focusLost: 0, streamId: 0};
  const {playback} = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace() {} }, SavedPlace: class {}, widget: { init() {}, show() {} },
    backgroundTaskManager, Route: class { update() {} }, Date: {now: () => now},
    native: {snapshot: () => state}, hilog: {error() {}, warn() {}}
  }, '{playback}');
  playback.context = {};
  playback.launch = {};
  const settle = () => new Promise(resolve => setImmediate(resolve));
  playback.tick();
  await settle();
  assert.deepEqual(calls, ['start']);
  assert.equal(playback.continuous, false);
  playback.tick();
  await settle();
  assert.deepEqual(calls, ['start']);
  now += 5000;
  fail = false;
  playback.tick();
  await settle();
  assert.deepEqual(calls, ['start', 'start']);
  assert.equal(playback.continuous, true);
  state.running = 0;
  playback.tick();
  await settle();
  assert.deepEqual(calls, ['start', 'start', 'stop']);
});

test('NearLink and hearing aids are declared so the route is not reported as an anonymized Bluetooth type', async () => {
  let name = '';
  let declared;
  let notify;
  const audio = {
    DeviceType: {SPEAKER:2, BLUETOOTH_SCO:7, BLUETOOTH_A2DP:8, HEARING_AID:30, NEARLINK:31},
    getAudioManager: () => ({
      getRoutingManager: () => ({declareDeviceTypesCompatibility: types => { declared = types; }}),
      getStreamManager: () => ({
        on: (_, fn) => { notify = fn; }, off: () => {},
        getCurrentAudioRendererInfoArray: async () => []
      })
    })
  };
  const route = load('Route',{audio,AppStorage:{setOrCreate: (_, v) => { name=v; }}},'new Route()');
  route.start();
  assert.deepEqual(declared, [31, 30]);
  route.update(5);
  notify([{streamId: 5, deviceDescriptors: [{deviceType: 31}]}]);
  assert.equal(name, '星闪音频');
  route.stop();
});

test('a playback problem becomes one plain prompt naming the track', () => {
  const { playback, problemText, directLabel } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace() {} }, SavedPlace: class {}, widget: { init() {}, show() {} },
    Route: class {}, native: {}
  }, '{playback, problemText, directLabel}');
  playback.queues.set(3, [{title: '第一首'}, {title: '坏文件'}]);
  const status = {generation: 3, noticeSeq: 0, noticeTrack: 1, noticeKind: 3, noticeValue: 0};
  assert.equal(playback.takeNotice(status), undefined);
  status.noticeSeq = 1;
  assert.equal(playback.takeNotice(status), '无法播放《坏文件》：文件已损坏');
  assert.equal(playback.takeNotice(status), undefined);
  Object.assign(status, {noticeSeq: 2, noticeTrack: 0, noticeKind: 6, noticeValue: 192000});
  assert.equal(playback.takeNotice(status), '无法播放《第一首》：当前输出设备不支持 192 kHz，无法按原规格播放');
  assert.match(problemText(1, 0), /重新选择音乐目录/);
  assert.equal(problemText(99, 0), '无法播放');
  assert.deepEqual([0, 1, 2].map(directLabel), ['未知', '未报告直通支持', '支持（实际通路未确认）']);
});

test('particle look emits by band level while playing and stops when paused', async () => {
  const trace = load('Trace',{},'trace');
  const signal = Float32Array.from({length:512}, (_,i) => Math.sin(2*Math.PI*i/40)*0.4);
  const src = readFileSync(new URL('../entry/src/main/ets/pages/Pulse.ets',import.meta.url),'utf8');
  const plain = src.slice(src.indexOf('export struct'),src.indexOf('  build()'))
    .replace('export struct Pulse', 'class Pulse')
    .replace(/@Prop @Watch\('[a-zA-Z]+'\) /g,'').replace(/@State /g,'').replace(/@Prop /g,'').replace(/@Component(Inactive|Active)/g,'')+'}';
  const js = stripTypeScriptTypes(plain, {mode:'transform'});
  const mocks = {
    trace, setInterval:()=>42,clearInterval:()=>{},
    native:{command(){},visual:()=>({pcm:signal,rate:44100,bands:[0.8,0.5,0.3,0.4]})},
    AppStorage:{setOrCreate(){}}, RenderingContextSettings:class {}, CanvasRenderingContext2D:class {}
  };
  const pulse=Function(...Object.keys(mocks),js+'; return new Pulse()')(...Object.values(mocks));
  Object.assign(pulse,{ready:true,playing:true,motionAllowed:true,tint:'#FFDD99',look:'particles',span:300});
  pulse.sync();
  pulse.sample();
  for (let i=0;i<12;i++){pulse.lastSample=Date.now();pulse.frame();}
  assert.ok(pulse.rates[0] > 0, String(pulse.rates));
  assert.equal(pulse.emitters().length, 3);
  assert.ok(pulse.emitters().every(e => e.size.width > 0));
  pulse.playing=false;
  pulse.sync();
  for(let i=0;i<30;i++) pulse.frame();
  assert.deepEqual(pulse.rates, [0, 0, 0]);
});

test('a restored queue starts paused at the saved place, and pausing saves the place', () => {
  let state = { generation: 0, track: 0, running: 0, playIntent: 0, positionMs: 0, sourceRate: 0, mode: 0 };
  const calls = [];
  const saved = [];
  const native = {
    setResolver() {}, clearResolver() {},
    snapshot: () => ({ ...state }),
    restore: (generation, count, track, ms, rate) => {
      calls.push(['restore', count, track, ms, rate]);
      state = { ...state, generation, track, running: 1, positionMs: ms, sourceRate: 0 };
    },
    command: (kind, value) => calls.push(['command', kind, value])
  };
  class SavedPlace {}
  const { playback, Command } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace: place => saved.push(place) }, SavedPlace, widget: { init() {}, show() {} },
    Route: class { start() {} update() {} stop() {} }, native,
    TrackDetails: class { constructor(t) { this.title = t.title; this.lyrics = []; } },
    setInterval: () => -1, clearInterval: () => {}, readDetails: () => new Promise(() => {})
  }, '{playback, Command}');
  playback.init({});
  const tracks = [{ title: 'A', uri: 'a' }, { title: 'B', uri: 'b' }];
  playback.restore({ tracks }, tracks[1], { uri: 'b', positionMs: 61234.4, rate: 96000, mode: 3 });
  assert.deepEqual(calls[0], ['command', Command.SetMode, 3]);
  assert.deepEqual(calls[1], ['restore', 2, 1, 61234, 96000]);
  // Already running: a second restore does nothing.
  playback.restore({ tracks }, tracks[0], { uri: 'a', positionMs: 0, rate: 0, mode: 0 });
  assert.equal(calls.filter(c => c[0] === 'restore').length, 1);
  playback.setForeground(false);
  assert.deepEqual(saved, []);
  state = { ...state, playIntent: 1, positionMs: 70500, sourceRate: 96000, mode: 3 };
  playback.command(Command.Pause);
  assert.equal(saved.at(-1).uri, 'b');
  assert.equal(saved.at(-1).positionMs, 70500);
  assert.equal(saved.at(-1).rate, 96000);
});

test('a card button before any playback restores the last queue, then plays', async () => {
  let state = { generation: 0, track: 0, running: 0, playIntent: 0, positionMs: 0, sourceRate: 0, mode: 0 };
  const calls = [];
  const native = {
    setResolver() {}, clearResolver() {},
    snapshot: () => ({ ...state }),
    restore: (generation, count, track, ms) => {
      calls.push(['restore', track, ms]);
      state = { ...state, generation, track, running: 1 };
    },
    command: (kind, value) => {
      calls.push(['command', kind]);
      if (kind === 1) { state.playIntent = 1; }
      if (kind === 0) { state.playIntent = 0; }
    }
  };
  const tracks = [{ title: 'A', uri: 'a' }, { title: 'B', uri: 'b' }];
  const library = { tracks };
  let loads = 0;
  const store = {
    init() {}, savePlace() {},
    restoreLibrary: async () => { loads++; return { library, usable: true }; },
    loadPlace: async () => ({ uri: 'b', positionMs: 4000, rate: 44100, mode: 0 })
  };
  const { playback, Command } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store, SavedPlace: class {}, widget: { init() {}, show() {} },
    Route: class { start() {} update() {} stop() {} }, native,
    TrackDetails: class { constructor(t) { this.title = t.title; this.lyrics = []; } },
    setInterval: () => -1, clearInterval: () => {}, readDetails: () => new Promise(() => {}),
    hilog: { warn() {}, error() {} }, avSession: { createAVSession: async () => { throw new Error('none'); } },
    wantAgent: { OperationType: {}, WantAgentFlags: {}, getWantAgent: async () => ({}) }
  }, '{playback, Command}');
  playback.init({ filesDir: '/data' });
  playback.init({ filesDir: '/other' });
  await playback.fromCard('toggle');
  assert.deepEqual(calls.filter(c => c[0] === 'restore'), [['restore', 1, 4000]]);
  assert.deepEqual(calls.at(-1), ['command', Command.Resume]);
  await playback.fromCard('toggle');
  assert.deepEqual(calls.at(-1), ['command', Command.Pause]);
  await playback.fromCard('next');
  assert.deepEqual(calls.at(-1), ['command', Command.Next]);
  // The page asking afterwards gets the same library without reading it again.
  assert.equal((await playback.restoreLast()).library, library);
  assert.equal(loads, 1);
});

test('card files: ids are kept once, a bad cover name is refused, the cover goes as an image fd', () => {
  const files = new Map();
  let nextFd = 10;
  const open = new Map();
  const fs = {
    OpenMode: { READ_ONLY: 0, WRITE_ONLY: 1, CREATE: 64, TRUNC: 512 },
    accessSync: p => files.has(p),
    readTextSync: p => files.get(p),
    openSync: (p, mode) => {
      if (mode === 0 && !files.has(p)) { throw new Error('missing'); }
      const fd = nextFd++;
      open.set(fd, p);
      return { fd };
    },
    writeSync: (fd, text) => files.set(open.get(fd), text),
    closeSync: file => open.delete(typeof file === 'number' ? file : file.fd),
    renameSync: (a, b) => { files.set(b, files.get(a)); files.delete(a); }
  };
  const formBindingData = { createFormBindingData: data => ({ data }) };
  const card = load('Card', { fs, formBindingData },
    '{CardState, readCard, writeCard, readForms, addForm, removeForm, bindingFor}');
  card.addForm('/d', '1');
  card.addForm('/d', '2');
  card.addForm('/d', '1');
  assert.deepEqual(card.readForms('/d'), ['2', '1']);
  card.removeForm('/d', '2');
  assert.deepEqual(card.readForms('/d'), ['1']);
  const state = new card.CardState();
  state.title = 'Song';
  state.playing = true;
  state.cover = '../../etc/passwd';
  card.writeCard('/d', state);
  assert.equal(card.readCard('/d').cover, '');
  assert.equal(card.readCard('/d').title, 'Song');
  files.set('/d/card-cover-1.jpg', 'jpeg');
  state.cover = 'card-cover-1.jpg';
  card.writeCard('/d', state);
  const binding = card.bindingFor('/d', card.readCard('/d'));
  assert.ok(binding.fd >= 0);
  assert.equal(binding.data.data.coverName, 'card-cover-1.jpg');
  assert.equal(binding.data.data.formImages['card-cover-1.jpg'], binding.fd);
  assert.equal(binding.data.data.playing, true);
});

test('the card gets the sung line, and a destroyed window saves the place and stops', () => {
  const { Line } = lyricsModule;
  let state = { generation: 1, track: 0, running: 1, playIntent: 1, playing: 1, positionMs: 1200,
    sourceRate: 44100, mode: 0, streamId: 0, focusLost: 0 };
  const calls = [], saved = [], shown = [];
  const native = {
    setResolver() {}, clearResolver() {}, snapshot: () => ({ ...state }),
    play: (generation) => { state.generation = generation; },
    command: kind => {
      calls.push(kind);
      if (kind === 6) Object.assign(state, {running:0, playing:0, playIntent:0, positionMs:0, sourceRate:0});
    }
  };
  const details = { title: 'A', artist: 'X', lyrics: [new Line(0, 'one'), new Line(1000, 'two'), new Line(2000, 'three')] };
  const { playback, Command } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace: p => saved.push(p) }, SavedPlace: class {},
    widget: { init() {}, show: (d, playing, line, next) => shown.push([d.title, playing, line, next]) },
    Route: class { start() {} update() {} stop() {} }, native,
    TrackDetails: class { constructor() { return details; } },
    setInterval: () => -1, clearInterval: () => {}, readDetails: () => new Promise(() => {}),
    hilog: { warn() {}, error() {} },
    backgroundTaskManager: { BackgroundMode: {}, startBackgroundRunning: async () => {}, stopBackgroundRunning: async () => {} }
  }, '{playback, Command}');
  playback.init({ filesDir: '/d' });
  const tracks = [{ title: 'A', uri: 'a', lyricOffsetMs: 0 }];
  playback.play({ tracks }, tracks[0]);
  assert.deepEqual(shown.at(-1), ['A', true, 'two', 'three']);
  state.positionMs = 91200;
  playback.stopForExit();
  assert.equal(saved.at(-1).positionMs, 91200);
  assert.equal(calls.at(-1), Command.Stop);
  playback.destroy();
  assert.deepEqual(saved.map(p => [p.positionMs,p.rate]), [[1200,44100],[91200,44100]]);
});

test('after the ability is destroyed, a card button restores the queue again', async () => {
  let state = { generation: 0, track: 0, running: 0, playIntent: 0, positionMs: 0, sourceRate: 0, mode: 0 };
  const restores = [];
  const native = {
    setResolver() {}, clearResolver() {}, snapshot: () => ({ ...state }),
    restore: (generation, count, track) => { restores.push(track); state = { ...state, generation, running: 1 }; },
    command: kind => { if (kind === 6) { state.running = 0; state.playIntent = 0; } if (kind === 1) { state.playIntent = 1; } }
  };
  const tracks = [{ title: 'A', uri: 'a' }];
  const { playback } = load('Playback', {
    currentLine: lyricsModule.currentLine,
    store: { init() {}, savePlace() {}, restoreLibrary: async () => ({ library: { tracks }, usable: true }),
      loadPlace: async () => ({ uri: 'a', positionMs: 0, rate: 0, mode: 0 }) },
    SavedPlace: class {}, widget: { init() {}, show() {} },
    Route: class { start() {} update() {} stop() {} }, native,
    TrackDetails: class { constructor(t) { this.title = t.title; this.lyrics = []; } },
    setInterval: () => -1, clearInterval: () => {}, readDetails: () => new Promise(() => {}),
    hilog: { warn() {}, error() {} }, avSession: { createAVSession: async () => { throw new Error('none'); } },
    wantAgent: { OperationType: {}, WantAgentFlags: {}, getWantAgent: async () => ({}) },
    backgroundTaskManager: { BackgroundMode: {}, startBackgroundRunning: async () => {}, stopBackgroundRunning: async () => {} }
  }, '{playback}');
  playback.init({ filesDir: '/d' });
  await playback.fromCard('toggle');
  playback.destroy();
  assert.equal(state.running, 0);
  playback.init({ filesDir: '/d' });
  await playback.fromCard('toggle');
  assert.deepEqual(restores, [0, 0]);
  assert.equal(state.playIntent, 1);
});

test('the compact player includes NearLink and follows spatial audio when the same stream moves', () => {
  let notify, spatial = false;
  const storage = new Map();
  const audio = {
    DeviceType: { SPEAKER: 2, NEARLINK: 31, HEARING_AID: 30 },
    getAudioManager: () => ({
      getRoutingManager: () => ({declareDeviceTypesCompatibility() {}}),
      getSpatializationManager: () => ({
        isSpatializationEnabledForCurrentDevice: () => spatial, on() {}, off() {}
      }),
      getStreamManager: () => ({
        on: (_, fn) => { notify = fn; }, off() {}, getCurrentAudioRendererInfoArray: async () => []
      })
    })
  };
  const {route, compactRouteBadge} = load('Route', {
    audio, AppStorage: {setOrCreate: (key, value) => storage.set(key, value)}
  }, '{route: new Route(), compactRouteBadge}');
  route.start();
  route.update(15);
  const move = deviceType => notify([{streamId:15, deviceDescriptors:[{deviceType}]}]);
  spatial = true;
  move(31);
  assert.equal(compactRouteBadge(storage.get('qyRoute')), '星闪');
  assert.equal(storage.get('qySpatial'), true);
  spatial = false;
  move(31);
  assert.equal(storage.get('qySpatial'), false);
  move(2);
  assert.equal(compactRouteBadge(storage.get('qyRoute')), '');
  assert.equal(storage.get('qySpatial'), false);
  route.stop();
});

test('diagnostics follow the latest effect readback on the same stream', async () => {
  const state = {streamId: 739, streamEffect: 1, track: 0};
  const {playback} = load('Playback', {
    Route: class {}, native: {snapshot: () => ({...state}), peakRss: () => 10},
    widget: {report: () => 'ok'}, AppStorage: {get: () => undefined}
  }, '{playback}');
  for (const [mode, label] of [[1, '流音效已关闭'], [2, '流音效为系统默认'], [0, '流音效未确认']]) {
    state.streamEffect = mode;
    const report = await playback.diagnosticSummary();
    assert.deepEqual(report.split('\n').filter(line => line.includes('流音效')), [label]);
  }
});

test('diagnostic preview omits titles, URIs and exception details, and a system dump requires opt-in', async () => {
  const secret = 'file:///private/music/私密曲名.flac';
  const written = [];
  let dumps = 0;
  const controller = {
    isActive: async () => true, getAVPlaybackState: async () => ({state:1}),
    getAVMetadata: async () => ({title:secret}), destroy: async () => {}
  };
  const {playback} = load('Playback', {
    Route: class {}, native: {snapshot: () => ({error:secret, diagnostic:secret, track:0}), peakRss: () => 10},
    widget: {report: () => 'ok'}, AppStorage: {get: () => undefined}, hilog: {warn() {}},
    picker: {DocumentSaveOptions: class {}, DocumentViewPicker: class {async save() {return ['report'];}}},
    fs: {OpenMode:{}, open:async () => ({fd:8}), write:async (_, text) => written.push(text), close:async () => {}},
    audio: {getAudioManager: () => ({getDebuggingManager: () => ({printAppInfo: () => dumps++})})}
  }, '{playback}');
  playback.session = {getController: async () => controller};
  playback.sessionFailed('元数据', {code:1234, message:secret});
  const summary = await playback.diagnosticSummary();
  assert.match(summary,/1234/);
  assert.doesNotMatch(summary,/私密曲名|file:|标题/);
  assert.equal(await playback.exportDiagnostics({}, summary),true);
  assert.deepEqual(written,[summary]);
  assert.equal(dumps,0);
  await playback.exportDiagnostics({}, summary, true);
  assert.equal(dumps,1);
});

test('bookmark saves cannot overtake an earlier in-flight file rename', async () => {
  let finish;
  const delayed = new Promise(resolve => { finish = resolve; });
  const events = [];
  const fs = {
    OpenMode:{}, open: async () => ({fd:1}), close:async () => {},
    write:async (_, text) => events.push(JSON.parse(text).positionMs),
    rename:async () => { await delayed; events.push('renamed'); }
  };
  const store = load('Store',{fs,fileShare:{OperationMode:{READ_MODE:1}}},'store');
  store.init({filesDir:'/data'});
  const first = store.savePlace({positionMs:1000});
  const last = store.savePlace({positionMs:90000});
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events,[1000]);
  finish();
  await Promise.all([first,last]);
  assert.deepEqual(events,[1000,'renamed',90000,'renamed']);
});
