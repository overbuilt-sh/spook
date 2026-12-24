// What pages do that make their styles and elements in scripts: rules in nested arrays that are
// flattened with a closure for each, names from a hash of every character, and trees of elements.
const isFunction = value => typeof value === 'function';
const isPlain = value => value !== null && typeof value === 'object' && value.constructor === Object;

function hash(seed, text) {
  let at = text.length;
  while (at) seed = (seed * 33) ^ text.charCodeAt(--at);
  return seed;
}

function name(code) {
  let text = '', rest = Math.abs(code);
  for (; rest > 52; rest = (rest / 52) | 0) text = letter(rest % 52) + text;
  return letter(rest % 52) + text;
}
function letter(code) { return String.fromCharCode(code + (code > 25 ? 39 : 97)); }

function flatten(chunk, context) {
  if (Array.isArray(chunk)) return [].concat.apply([], chunk.map(part => flatten(part, context)));
  if (chunk === undefined || chunk === null || chunk === false || chunk === '') return [];
  if (isFunction(chunk)) return flatten(chunk(context), context);
  if (isPlain(chunk)) return Object.keys(chunk).map(key => key.replace(/([A-Z])/g, '-$1').toLowerCase() + ': ' + chunk[key] + ';');
  return [chunk.toString()];
}

function css(strings) {
  const rules = [strings[0]];
  for (let i = 1; i < arguments.length; i++) rules.push(arguments[i], strings[i]);
  return rules;
}

function merge(target) {
  for (let i = 1; i < arguments.length; i++) {
    const source = arguments[i];
    for (const key in source) if (Object.prototype.hasOwnProperty.call(source, key)) target[key] = source[key];
  }
  return target;
}

function element(type, props) {
  const own = {};
  let key = null;
  for (const name in props) if (name === 'key') key = '' + props[name]; else own[name] = props[name];
  const count = arguments.length - 2;
  if (count === 1) own.children = arguments[2];
  else if (count > 1) own.children = Array.prototype.slice.call(arguments, 2);
  return { type, key, props: own, owner: null };
}

const theme = { space: [0, 4, 8, 16], colors: { ink: '#222', paper: '#fff' }, sizes: { small: 400, large: 1000 } };
const media = size => (...parts) => css`@media (min-width: ${p => p.theme.sizes[size]}px) { ${css.apply(null, parts)} }`;
const known = new Map();

function styled(tag, rules) {
  return props => {
    const context = merge({}, props, { theme });
    const text = flatten(rules, context).join('');
    const code = hash(hash(5381, tag), text) >>> 0;
    if (!known.has(code)) known.set(code, name(code));
    return element(tag, merge({}, props, { className: [props.className, known.get(code)].filter(Boolean).join(' ') }), props.children);
  };
}

const Box = styled('div', css`display: flex; color: ${p => p.theme.colors.ink}; ${p => p.wide && css`width: 100%;`}
  padding: ${p => p.theme.space[p.pad || 1]}px; ${media('small')`margin: 0 ${p => p.theme.space[2]}px;`} ${media('large')`margin: 0;`}`);
const Text = styled('span', css`font: 16px serif; ${{ lineHeight: 1.5, fontWeight: 'bold' }} ${p => (p.quiet ? 'opacity: .5;' : null)}`);
const Card = ({ title, index, children }) =>
  element(Box, { key: index, wide: index % 3 === 0, pad: index % 4 },
    element(Text, { quiet: index % 2 === 1 }, title), element('ul', null, children.map((child, k) => element('li', { key: k }, child))));

function render(node, out) {
  if (node === null || node === undefined || node === false) return out;
  if (Array.isArray(node)) { node.forEach(child => render(child, out)); return out; }
  if (typeof node !== 'object') { out.push(String(node)); return out; }
  if (isFunction(node.type)) return render(node.type(node.props), out);
  out.push('<', node.type, node.props.className ? ' class="' + node.props.className + '">' : '>');
  render(node.props.children, out);
  out.push('</', node.type, '>');
  return out;
}

function run() {
  let length = 0;
  for (let i = 0; i < 300; i++) {
    length += render(element(Card, { title: 'Story ' + i, index: i }, ['one', i, 'three']), []).join('').length;
  }
  return length + ':' + known.size;
}
