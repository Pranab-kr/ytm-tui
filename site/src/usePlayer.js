import { useEffect, useEffectEvent, useRef, useState } from "react";
import { tracks } from "./tracks";

function makeLoop(audio, index) {
  const rate = 24000,
    beat = 60 / (76 + index * 5),
    length = Math.round(rate * beat * 16);
  const buffer = audio.createBuffer(1, length, rate),
    samples = buffer.getChannelData(0);
  function tone(note, start, duration, volume, decay) {
    const hz = 440 * 2 ** ((note + tracks[index].pitch - 69) / 12),
      offset = Math.floor(start * beat * rate);
    const limit = duration * beat * rate;
    for (let i = 0; i < limit; i++) {
      const t = i / rate,
        angle = t * hz * Math.PI * 2;
      const level =
        Math.min(1, t * 65, (limit - i) / 1700) * Math.exp(-decay * t);
      samples[(offset + i) % length] +=
        volume * level * (Math.sin(angle) + 0.19 * Math.sin(angle * 2.005));
    }
  }
  const chords = [
    [53, 57, 60, 64],
    [52, 55, 59, 62],
    [50, 53, 57, 60],
    [48, 52, 55, 59],
  ];
  chords.forEach((chord, bar) => {
    const first = bar * 4;
    chord.forEach((note, i) => tone(note, first + i * 0.05, 4.6, 0.065, 0.48));
    tone(chord[0] - 12, first, 3.5, 0.16, 0.94);
    for (let i = 0; i < 5; i++) {
      const at = first + [0, 0.75, 1.5, 2.5, 3.25][i];
      const pitch = chord[(i * 3 + index + bar) % 4] + 12;
      tone(pitch, at, 2.2, 0.105, 2.6);
      tone(pitch, at + 0.75, 1.5, 0.024, 3.7);
    }
  });
  return buffer;
}

// Create the context only after a user gesture. AudioContext is the playback
// clock so background tab throttling doesn't put the lyrics out of sync.
export function usePlayer() {
  const audio = useRef();
  const startTime = useRef(0);
  const cache = useRef(new Map());
  const [index, setIndex] = useState(0);
  const [position, setPosition] = useState(74);
  const [start, setStart] = useState(null);
  const playing = Boolean(start);
  const analyser = useRef();
  const [error, setError] = useState(false);
  const [volume, setVolume] = useState(0.8);
  const track = tracks[index];
  const gain = useRef();

  useEffect(
    () => () => {
      audio.current?.close();
    },
    [],
  );
  useEffect(() => {
    if (gain.current)
      gain.current.gain.setTargetAtTime(
        volume,
        audio.current.currentTime,
        0.015,
      );
  }, [volume]);

  function toggle() {
    if (playing) {
      setPosition(audio.current.currentTime - startTime.current);
      setStart(null);
    } else play(index, position);
  }
  function play(next, offset) {
    setIndex(next);
    setPosition(offset);
    try {
      if (!audio.current) {
        const context = new AudioContext();
        audio.current = context;
        gain.current = context.createGain();
        gain.current.gain.value = volume;
        analyser.current = context.createAnalyser();
        analyser.current.fftSize = 1024;
        analyser.current.smoothingTimeConstant = 0.48;
        gain.current.connect(analyser.current);
        analyser.current.connect(context.destination);
      }
      const context = audio.current;
      context.resume().catch(fail);
      if (!cache.current.has(next))
        cache.current.set(next, makeLoop(context, next));
      setError(false);

      startTime.current = context.currentTime - offset;
      setStart({ index: next, offset, analyser: analyser.current });
    } catch {
      fail();
    }
  }
  function fail() {
    setStart(null);
    setError(true);
  }
  function skip(by) {
    const next = (index + by + tracks.length) % tracks.length;
    if (playing) play(next, 0);
    else {
      setIndex(next);
      setPosition(0);
    }
  }
  function seek(time) {
    if (time >= track.duration) return skip(1);
    if (playing) play(index, time);
    else setPosition(time);
  }
  const advance = useEffectEvent(() => skip(1));
  useEffect(() => {
    if (!start) return;
    const context = audio.current;
    const source = context.createBufferSource();
    source.buffer = cache.current.get(start.index);
    source.loop = true;
    source.connect(gain.current);
    source.start(0, start.offset % source.buffer.duration);
    const id = setInterval(() => {
      const elapsed = context.currentTime - startTime.current;
      if (elapsed >= tracks[start.index].duration) advance();
      else setPosition(elapsed);
    }, 150);
    return () => {
      clearInterval(id);
      source.stop();
      source.disconnect();
    };
  }, [start]);
  return {
    index,
    track,
    playing,
    position,
    toggle,
    play,
    skip,
    seek,
    error,
    volume,
    setVolume,
    analyser: start?.analyser,
  };
}
