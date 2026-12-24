// A small machine written in JavaScript, as minified and packed code often is one: a loop around
// a large switch, a stack in an array, handlers in closures, and strings taken apart and built.
const program = (() => {
  const code = [];
  const emit = (...parts) => code.push(...parts);
  // let i = 0, sum = 7, text = ''
  emit(0, 0, 11, 0, 0, 7, 11, 1, 0, 0, 11, 2);
  const loop = code.length;
  // sum = ((sum * 31) ^ i) >>> 0 & 0xffffff
  emit(10, 1, 0, 31, 3, 10, 0, 5, 0, 0xffffff, 6, 11, 1);
  // sum += table[i & 15], and through a handler
  emit(10, 1, 10, 0, 0, 15, 6, 12, 1, 11, 1, 10, 1, 13, 2, 11, 1);
  // text += the character of sum % 26, on every eighth turn
  emit(10, 0, 0, 7, 6, 15, 0);
  const skip = code.length - 1;
  emit(10, 1, 0, 26, 4, 14, 0);
  code[skip] = code.length;
  // if (++i < limit) goto loop
  emit(10, 0, 0, 1, 1, 9, 11, 0, 10, 0, 16, 8, 17, loop, 18);
  return code;
})();

function pack(code) {
  let text = '';
  for (const value of code) text += String.fromCharCode(65 + (value & 63), 65 + ((value >> 6) & 63), 65 + ((value >> 12) & 63), 65 + ((value >> 18) & 63));
  return text;
}

function unpack(text) {
  const code = [];
  for (let i = 0; i < text.length; i += 4) {
    let value = 0;
    for (let k = 3; k >= 0; k--) value = (value << 6) | (text.charCodeAt(i + k) - 65);
    code.push(value);
  }
  return code;
}

const packed = pack(program);

function machine(code, limit) {
  const stack = [], variables = [], table = [], text = [];
  for (let i = 0; i < 16; i++) table[i] = (i * 2654435761) >>> 20;
  const handlers = [a => a, a => a + 1, a => (a ^ (a >>> 5)) & 0xffffff, a => -a].map(f => () => { stack.push(f(stack.pop())); });
  let at = 0, steps = 0, a, b;
  for (;;) {
    steps++;
    switch (code[at++]) {
      case 0: stack.push(code[at++]); break;
      case 1: b = stack.pop(); a = stack.pop(); stack.push(a + b); break;
      case 2: b = stack.pop(); a = stack.pop(); stack.push(a - b); break;
      case 3: b = stack.pop(); a = stack.pop(); stack.push(a * b); break;
      case 4: b = stack.pop(); a = stack.pop(); stack.push(a % b); break;
      case 5: b = stack.pop(); a = stack.pop(); stack.push((a ^ b) >>> 0); break;
      case 6: b = stack.pop(); a = stack.pop(); stack.push(a & b); break;
      case 7: b = stack.pop(); a = stack.pop(); stack.push(a | b); break;
      case 8: b = stack.pop(); a = stack.pop(); stack.push(a < b); break;
      case 9: break;
      case 10: stack.push(variables[code[at++]]); break;
      case 11: variables[code[at++]] = stack.pop(); break;
      case 12: a = stack.pop(); stack[stack.length - 1] += table[a]; at++; break;
      case 13: handlers[code[at++]](); break;
      case 14: a = stack.pop(); text[text.length] = String.fromCharCode(97 + a); at++; break;
      case 15: a = code[at++]; if (stack.pop() !== 0) at = a; break;
      case 16: stack.push(limit); break;
      case 17: a = code[at++]; if (stack.pop()) at = a; break;
      case 18: return variables[1] + ':' + steps + ':' + text.join('').slice(-12);
      default: throw new Error('unknown step');
    }
  }
}

function run() {
  let result;
  for (let i = 0; i < 4; i++) result = machine(unpack(packed), 10000);
  return result;
}
