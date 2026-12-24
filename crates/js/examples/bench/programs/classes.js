// Classes with fields, private names, accessors, inheritance and super.
class Shape {
    #id = 1;
    name = "shape";
    constructor(n) { this.n = n; }
    get id() { return this.#id; }
    set id(value) { this.#id = value; }
    area() { return 0; }
    describe() { return this.area() + this.#id; }
}
class Square extends Shape {
    sides = 4;
    constructor(n) { super(n); this.id = n; }
    area() { return this.n * this.n; }
    describe() { return super.describe() + this.sides; }
}
class Circle extends Shape {
    area() { return this.n * 3; }
    static unit() { return new Circle(1); }
}
function run() {
    let sum = 0;
    for (let i = 0; i < 10000; i++) {
        const shapes = [new Square(i % 10), new Circle(i % 7), Circle.unit()];
        for (let k = 0; k < 3; k++) sum += shapes[k].describe() + shapes[k].id;
        if (shapes[0] instanceof Shape) sum++;
    }
    return sum;
}
