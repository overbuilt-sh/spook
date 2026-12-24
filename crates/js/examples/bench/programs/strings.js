// Building, searching and taking strings apart.
const words = "the quick brown fox jumps over the lazy dog and runs away from it all".split(" ");
function run() {
    let text = "";
    for (let i = 0; i < 5000; i++) text += words[i % words.length] + " ";
    let sum = text.length;
    for (let i = 0; i < text.length; i++) sum = (sum * 31 + text.charCodeAt(i)) | 0;
    for (const word of text.split(" ")) {
        if (word.startsWith("qu")) sum++;
        sum += word.toUpperCase().length + word.indexOf("o") + word.slice(1, 3).length;
        if (word === "fox") sum += 2;
        if (word[0] === "t") sum += 3;
    }
    const names = [];
    for (let i = 0; i < 5000; i++) names.push(`item-${i % 100} ${words[i % 7]}`.trim());
    return sum + names.join(",").length + text.replace("fox", "cat").lastIndexOf("cat");
}
