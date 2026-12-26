// Runs beside the page: takes the microphone in pieces of 960 samples, and plays what comes in without gaps.
class Line extends AudioWorkletProcessor {
  constructor() {
    super();
    this.heard = [];
    this.at = 0;
    this.said = new Int16Array(960);
    this.n = 0;
    this.port.onmessage = (e) => {
      this.heard.push(new Int16Array(e.data));
      // More than 0.4 seconds in the queue makes a conversation slow. The oldest goes.
      while (this.heard.length > 7) this.heard.shift();
    };
  }
  process([input], [output]) {
    const out = output[0];
    for (let i = 0; i < out.length; i++) {
      const now = this.heard[0];
      out[i] = now ? now[this.at++] / 32768 : 0;
      if (now && this.at >= now.length) {
        this.heard.shift();
        this.at = 0;
      }
    }
    for (const x of input[0] ?? []) {
      this.said[this.n++] = Math.max(-1, Math.min(1, x)) * 32767;
      if (this.n === 960) {
        this.port.postMessage(this.said.slice().buffer);
        this.n = 0;
      }
    }
    return true;
  }
}
registerProcessor('line', Line);
