// Regular expressions as pages use them: tests, matches, replacements.
const line = "2026-12-24 GET https://example.com/path/to/page?id=42&name=spook&empty= 200 (Mozilla/5.0; Linux x86_64)";
function run() {
    let sum = 0;
    for (let i = 0; i < 400; i++) {
        const [, year, month] = /(\d{4})-(\d\d)-(\d\d)/.exec(line);
        sum += +year + +month;
        sum += line.replace(/[aeiou]/g, c => c.toUpperCase()).length;
        for (const m of line.matchAll(/([a-z]+)=([^&\s]*)/g)) sum += m[1].length + m[2].length;
        if (/firefox|chrome|safari|spook/i.test(line)) sum++;
        sum += line.split(/[\s/?&]+/).length;
        sum += "  some-css-name  ".replace(/^\s+|\s+$/g, "").replace(/-([a-z])/g, (_, c) => c.toUpperCase()).length;
        if (/^(?:\s*\w+)+$/.test("one two three four")) sum++;
    }
    return sum;
}
