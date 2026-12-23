// Finds text in the page. The app calls this as the body of a function, in a
// world of its own that nothing in the document can reach.
//
//   text  what to find
//   step  "next" or "previous": goes to that match
//         "nearest": goes to the first match from here on, while text is typed
//         "stay": marks the matches, but leaves the page where it is
//         "end": ends the search
//
// Returns what to say about it, such as "2 of 7".

let search = globalThis.search;
if (step === "end") {
  // The match stays selected: that shows where it was, and Copy copies it.
  if (search?.current >= 0) {
    getSelection().removeAllRanges();
    getSelection().addRange(match(search.current));
  }
  CSS.highlights.clear();
  delete globalThis.search;
  return "";
}
search ??= globalThis.search = { ...read(), needle: "", matches: [], current: -1 };

let needle = "";
fold(text, "", (c) => (needle += c));
const before = search.matches[search.current];
const typed = needle !== search.needle;
if (typed) Object.assign(search, { needle, matches: all(needle) });

const count = search.matches.length;
if (!count || step === "stay") {
  search.current = -1;
} else if (typed || step === "nearest" || before === undefined) {
  // Typing on stays at the same place. A new search starts with what is in view.
  const next = before === undefined ? firstInView() : search.matches.findIndex((at) => at >= before);
  search.current = next in search.matches ? next : 0;
} else {
  search.current = (search.current + (step === "next" ? 1 : count - 1)) % count;
}

mark();
if (search.current < 0) return count ? `${count} found` : needle && "Not found";
reveal(search.current);
return `${search.current + 1} of ${count}`;

/// Everything the page says, folded, and where each character comes from. A line
/// break stands between blocks, so that nothing is found across them.
function read() {
  const inline =
    "a,abbr,b,bdi,bdo,cite,code,del,dfn,em,font,i,ins,kbd,mark,q,s,samp,small,span,strike,strong,sub,sup,time,tt,u,var";
  const walker = document.createTreeWalker(document.querySelector("main"), NodeFilter.SHOW_TEXT);
  const [nodes, offsets] = [[], []];
  let [folded, last, block] = ["", "", null];
  for (let node; (node = walker.nextNode()); ) {
    const add = (c, at) => {
      folded += c;
      nodes.push(node);
      offsets.push(at);
    };
    const own = node.parentElement.closest(`:not(${inline})`);
    if (own !== block) add((last = "\n"), 0);
    block = own;
    last = fold(node.data, last, add);
  }
  return { folded, nodes, offsets };
}

/// Passes on a text without what makes no difference here: case, accents, the
/// shape of quotes, and how much white space there is.
function fold(text, last, add) {
  for (let at = 0; at < text.length; at++) {
    let folded = text[at].toLowerCase();
    if (folded > "\x7f") {
      folded = folded.normalize("NFD").replace(/[\u0300-\u036f]/g, "").normalize("NFC");
      folded = folded.replace(/[‘’]/, "'").replace(/[“”]/, '"');
    }
    for (let c of folded) {
      if (c <= " " || c === "\u00a0") c = " ";
      if (c === " " && (last === " " || last === "\n")) continue;
      add(c, at);
      last = c;
    }
  }
  return last;
}

function all(needle) {
  const matches = [];
  if (needle) {
    const { folded } = search;
    for (let at = -needle.length; (at = folded.indexOf(needle, at + needle.length)) >= 0; ) matches.push(at);
  }
  return matches;
}

/// Where a match is in the page.
function match(index) {
  const { nodes, offsets, needle, matches } = search;
  const start = matches[index];
  const end = start + needle.length - 1;
  const range = new Range();
  range.setStart(nodes[start], offsets[start]);
  range.setEnd(nodes[end], offsets[end] + 1);
  return range;
}

/// The first match that is not above what the window shows.
function firstInView() {
  let [low, high] = [0, search.matches.length];
  while (low < high) {
    const middle = (low + high) >> 1;
    if (match(middle).getBoundingClientRect().bottom > 0) high = middle;
    else low = middle + 1;
  }
  return low;
}

/// Colours the matches (see style.css). Many thousands would slow the page down,
/// so only the nearest are coloured.
function mark() {
  const found = new Highlight();
  const middle = search.current >= 0 ? search.current : firstInView();
  const first = Math.max(0, middle - 500);
  const last = Math.min(search.matches.length, middle + 500);
  for (let index = first; index < last; index++) found.add(match(index));
  const current = new Highlight();
  current.priority = 1;
  if (search.current >= 0) current.add(match(search.current));
  CSS.highlights.set("found", found);
  CSS.highlights.set("current", current);
}

/// Brings a match into view.
function reveal(index) {
  const range = match(index);
  const parents = [];
  for (let parent = range.startContainer.parentElement; parent; parent = parent.parentElement) parents.push(parent);
  for (const parent of parents) if (parent.tagName === "DETAILS") parent.open = true;
  const place = () => range.getClientRects()[0] ?? range.getBoundingClientRect();
  // Long lines of code and wide tables scroll by themselves.
  for (const parent of parents) {
    const [box, at] = [parent.getBoundingClientRect(), place()];
    if (parent.scrollWidth > parent.clientWidth && (at.left < box.left || at.right > box.right)) {
      parent.scrollLeft += at.left - box.left - box.width / 3;
    }
  }
  const { top, bottom } = place();
  if (top < 30 || bottom > innerHeight - 30) scrollBy({ top: top - innerHeight / 3, behavior: "instant" });
}
