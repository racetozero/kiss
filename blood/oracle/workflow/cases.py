"""Prints workflow scripts for the parity check: a fixed set, then random ones.

Usage: python3 cases.py [RANDOM_COUNT] [SEED]

A case starts with a line `=== NAME OPTIONS_JSON`; the script follows. The fixed set reaches every
parser rejection, every run error, and every builtin and method. Random cases are small programs
from a grammar, half of them damaged afterwards.
"""

import json
import random
import sys

HEADER: str = "export const meta = { name: 'test', description: 'A test workflow' }\n"

# Scripts that are refused, as they stand.
REFUSED: list[str] = [
    "",
    "return 1",
    "const a = await agent('x')\nreturn a\n",
    "export const meta = { name: 'x' }\nreturn 1\n",
    "export const meta = { description: 'x' }\nreturn 1\n",
    "export const meta = { name: '  ', description: 'x' }",
    "export const meta = { name: 'x', description: '\\t' }",
    "export const meta = { name: 1, description: 'x' }",
    "export const meta = { name: 'x', description: null }",
    "export const meta = { name: 'x', description: make() }",
    "export const meta = { name: 'x', description: 'y', a: -1 }",
    "export const meta = { name: `x`, description: 'y' }",
    "export const meta = { name: 'x', description: 'y', a: [1, { b: c }] }",
    "export const meta = { name }",
    "export const meta = 1",
    "export const meta = [1]\n",
    "export const other = {}",
    "export let meta = {}",
    "export meta",
    "export",
    "export const",
    "export const 5",
    "export const meta",
    "export const meta { }",
    "\n\n  export const meta = { name: 'x', description: 'y' }\n  export const meta = { name: 'x', description: 'y' }",
]

# Bodies behind the usual header that the parser refuses.
REFUSED_BODIES: list[str] = [
    "a == b", "a != b", "[...list]", "value?.field", "a & b", "a | b", "a ^ b", "~a", "#", "@", "\\", "const señor = 1", "a → b", "\x00", "\x01",
    "'open", '"open', "'line\nbreak'", "'a\\", "'\\q'", "'\\é'", "'\\u0041'", "`open", "`open ${a}", "`open ${a", "`a ${ b", "`${`${`${1}`}`}`",
    "/* open", "/* open *", "/*/ a", "a /* b */ c", "// only a comment",
    "`${1 2}`", "`${}`", "`${a;b}`",
    "`" + "${`" * 17 + "x" + "`}" * 17 + "`",
    "`" + "${`" * 15 + "x" + "`}" * 15 + "`",
    "const", "const 1 = 2", "const a", "const a 1", "const a =", "const a = ;", "const if = 1", "const var = 1", "const typeof = 1", "let class = 1",
    "if", "if (", "if (a", "if (a)", "if a", "if (a) {", "if (a) { b", "if (a) b else", "if (a) { } else {", "else { }",
    "for", "for (", "for (a of b) {}", "for (let i = 0; i < 3; i++) {}", "for (const a in b) {}", "for (const a of) {}", "for (const a of b", "for (const a of b) {",
    "for (const 1 of b) {}", "for (const undefined of b) {}", "for (const a", "for (var a of b) {}", "for await (const a of b) {}",
    "while", "while (", "while (a", "while (a) {", "while a", "while (a)",
    "return )", "break 1", "of", "of = 1", "}", ")", "]", ",", ":", "?", "=>", "=", "===", "*", "/", "%", "<", ".", ".a", "a.", "a.1", "a.'b'", "a.)",
    "a b c(", "a(", "a(1", "a(1,", "a(1 2)", "a(,)", "a(1,,2)", "a[", "a[1", "a[1 2]", "a[]", "a[,]",
    "[1", "[1,", "[1 2]", "[,]", "[1,,2]", "(", "(1", "(1 2)", "()", "(,)", "(a, b)", "(a, 1) => a", "(a b) => a", "(a, var) => a", "((a)) => a", "(a, , b) => a",
    "x =>", "x => {", "x => }", "() =>", "(a) => {", "const f = x => { return",
    "({", "({ a", "({ a: ", "({ a: 1", "({ a: 1 b: 2 })", "({ [a]: 1 })", "({ 1: 1 })", "({ , })", "({ a: 1,, })", "({ 'a' })",
    "a ? b", "a ? b :", "a ? : c", "a ?", "1 = 2", "f() = 2", "a + b = 2", "'x' = 1", "(a) = 1\nreturn 1 = 1", "[a] = [1]", "a = ", "a =\n",
    "+1", "+ a", "a + +b", "++a", "--a", "a++", "a--", "i++ + 1", "a.b++", "a[0]--", "f()++", "!", "-", "- -", "await", "new", "await +1", "!++a",
    "a &&", "a ||", "a ??", "a + ", "a - ", "a ===", "a <", "a && || b", "1 1", "1.", "1.a", "1..a", "0x10", "1_000", "1e", "1e+", "09", "5 5",
    "do { } while (a)", "function f() {}", "class A {}", "try { } catch (e) { }", "catch", "finally", "throw 1", "switch (a) {}", "case 1", "import fs from 'fs'",
    "require('fs')", "typeof a", "a instanceof b", "a in b", "delete a.b", "yield 1", "async () => 1", "undefined", "return undefined", "const a = undefined",
    "var a = 1", "f(function () {})", "a = async x => x",
    "const a = " + "(" * 200 + "1" + ")" * 200, "return " + "[" * 8 + "]" * 8, "return " + "[" * 9 + "]" * 9, "return " + "[" * 10 + "]" * 10,
    "{ a: 1 }", "{ }", "a: 1", "a\n(b", "a\n[1", "return\n+1", "const a = 1 const b = 2",
    "if (1) " * 60 + "log(1)", "if (1) " * 70 + "log(1)", "if (a) { } " + "else if (b) { } " * 80,
]

# Expressions whose value the script returns.
VALUES: list[str] = [
    # numbers and their text
    "1", "1.5", "0.1 + 0.2", "1e3", "1e21", "1e20", "123456789012345680000", "9007199254740993", "1e300", "1e-7", "1.5e-10", "5e-324", "1.7976931348623157e308", "1e999", "-0", "0", "-5",
    "String(1e21)", "String(1.5e21)", "String(1e20)", "String(123456789012345680000)", "String(9007199254740993)", "String(1e300)", "String(1e-7)", "String(1.25e-10)", "String(5e-324)",
    "String(0.1 + 0.2)", "String(1 / 3)", "String(-0)", "String(1 / 0)", "String(-1 / 0)", "String(0 / 0)", "String(100)", "String(1e15 + 0.5)", "String(-1.5e-9)", "String(0.00001)", "String(1e16)", "String(123456.789)",
    "String(18446744073709551615)", "9223372036854775807", "9223372036854775808", "-9223372036854775808", "4294967296 * 4294967296", "[1 / 0, 0 / 0]",
    # operators
    "7 % 3", "-7 % 3", "7 % -3", "7.5 % 2", "7 % 0", "1 / 0 % 2", "2 * 3 + 4", "2 + 3 * 4", "(2 + 3) * 4", "10 - 4 - 3", "2 / 4 / 2", "- - 5", "!-1", "-'3'", "-'x'", "!!'a'", "!''", "!!!0",
    "'a' + 1", "1 + 'a'", "'a' + null", "'a' + true", "'a' + [1, [2, 3]]", "'a' + { b: 1 }", "'a' + agent", "'a' + Math", "'a' + (x => x)", "1 + true", "1 + null", "[1] + [2]", "null + null", "true + true", "({}) + 1",
    "'5' - 2", "'5' * '2'", "' 7 ' - 0", "'' - 1", "'1e2' * 1", "'+5' * 1", "'.5' * 1", "'5.' * 1", "'inf' * 1", "'Infinity' * 1", "'-nan' * 1", "'0x10' * 1", "'\\u00a0'", "'1 2' * 1", "[] * 1", "[5] * 1", "Math * 1",
    "1 === 1", "1 === '1'", "null === null", "0 === -0", "0 / 0 === 0 / 0", "'a' === 'a'", "[] === []", "args === args", "agent === agent", "agent === log", "Math === Math", "(x => x) === (x => x)", "1 !== 2", "'a' !== 'b'",
    "1 < 2", "2 < 1", "'a' < 'b'", "'a' < 'B'", "'10' < '9'", "'10' < 9", "null < 1", "'a' < 1", "'a' > 1", "'a' <= 1", "'a' >= 1", "2 <= 2", "3 >= 4", "3 > 2", "'é' > 'z'", "'' < 'a'", "'ab' <= 'a'", "[] < 1", "0 / 0 < 1", "true > false",
    "1 && 2", "0 && 2", "1 || 2", "0 || 2", "null ?? 3", "0 ?? 3", "'' || 'x'", "null && a", "1 || a", "1 ?? a", "[] && 1", "0 || null ?? 5", "1 && 2 || 3", "null || 0 && 1",
    "1 ? 2 : 3", "0 ? 2 : 3", "1 ? 0 ? 1 : 2 : 3", "null ? 1 : 0 ? 2 : 3", "'' ? 1 : 2", "1 < 2 === true", "1 + 1 === 2 && 2 > 1",
    "await 5", "await await 5", "await -5", "- await 5",
    # templates and text
    "`a${1}b${[1, null, 'x']}c`", "`${null}${true}${{}}${agent}${Math}${x => x}`", "`$ $$ $a \\${1} \\``", "``", "`a\nb`", "`${`${1}`}`", "`${{ a: 1 }.a}`", "'\\n\\r\\t\\0\\\\\\'\\\"\\`\\$'", "'a\\\nb'", '"it\'s"',
    "`${1}${2}`", "`{}`", "`}${1}{`",
    # objects
    "{ a: 1, 'b c': 2, if: 3, var: 4, }", "{ a: 1, a: 2 }", "({ a: 1, a: 2 }).a", "Object.keys({ a: 1, a: 2 })", "{ a: { b: { c: [] } } }", "({ a: 1 })['a']", "({ a: 1 }).b", "({ a: 1 })[1]", "({ '1': 5 })[1]", "({ 'null': 5 })[null]",
    "({ if: 1 }).if", "({ undefined: 1 }).undefined", "({ 'a,b': 3 })[['a', 'b']]", "Object.keys({ b: 1, a: 2 })", "Object.values({ b: 1, a: [2] })", "Object.entries({ b: 1, a: 2 })", "Object.keys({})", "Object.keys([])", "Object.values('a')",
    "Object.entries(null)", "Object.keys()", "Object.keys(1, 2)",
    # arrays
    "[]", "[1, 'a', null, true, [2], { a: 3 }]", "[1, 2,]", "[1, 2][0]", "[1, 2][5]", "[1, 2][-1]", "[1, 2][0.5]", "[1, 2][0 / 0]", "[1, 2][1 / 0]", "[1, 2]['0']", "[1, 2][null]", "[1, 2].length", "[agent, Math, x => x]",
    "[1, 2, 3].map(x => x * 2)", "[1, 2, 3].map((x, i) => x * i)", "[1, 2, 3].map((x, i, all) => all)", "[1, 2].map(String)", "['1', '2x'].map(Number)", "[].map(5)", "[1].map(5)", "[1].map()", "['3', '4'].map(parseInt)", "[[1, 2], [3]].map(Math.max)",
    "[1, 2, 3].filter(x => x > 1)", "[0, 1, '', 'a', null, [], {}].filter(Boolean)", "[1].filter()", "[].filter()", "[3, 4].filter((x, i) => i)", "[1, 2, 3].find(x => x > 1)", "[1].find(x => x > 1)", "[1].find()", "[].find()", "[null].find(x => true)",
    "[1, 2].some(x => x > 1)", "[1, 2].every(x => x > 1)", "[].some(x => x)", "[].every(x => x)", "[1].some()", "[1].every(1)", "[1, 2].every(x => x)", "[0, 1].some(Boolean)",
    "[1, 2].push(3)", "[1, 2].push()", "[1, 2].push(3, 4, [5])", "[1, null, 'a', [2, null]].join()", "[1, 2].join('-')", "[1, 2].join(null)", "[].join('x')", "[1, 2].join('')", "[[1, 2], [3]].join(';')", "[1, 2].join(0)",
    "[1, 2, 3, 4].slice(1, 3)", "[1, 2, 3].slice(-2)", "[1, 2, 3].slice()", "[1, 2, 3].slice(2, 1)", "[1, 2, 3].slice(0, -1)", "[1, 2, 3].slice(-9, 9)", "[1, 2, 3].slice(1.9)", "[1, 2, 3].slice('1')", "[1, 2, 3].slice(0 / 0, 1 / 0)", "[1, 2, 3].slice(-1 / 0)",
    "[1, 2].includes(2)", "[1, 2].includes('2')", "[null].includes()", "[[1]].includes([1])", "[1, 2, 1].indexOf(1)", "[1].indexOf(5)", "[0 / 0].indexOf(0 / 0)", "['a'].indexOf('a')", "[1].concat(2, [3, [4]], null)", "[1].concat()",
    "[1, [2, [3]], null].flat()", "[].flat()", "[1, 2, 3].reverse()", "[3, 1, 2, 10].sort()", "['b', 'a', 'é', 'B', ''].sort()", "[null, 'z', 'a', true].sort()", "[{ a: 1 }, 'a', { b: 2 }].sort()", "[2, 1].sort((a, b) => a - b)", "[2, 1].sort(null)",
    "[1].nope()", "[1].reduce((a, b) => a)", "[1].forEach(x => x)", "[1].map", "[1].foo", "[1].length()", "[1, 2, 3].map(x => x).filter(x => x > 1).map(x => `${x}`)",
    "[[1, 2], [3, 4]].map(r => r.map(x => x + 1))", "['a', 'b'].map(x => ['c'].map(y => x + y))",
    # strings
    "'abc'.length", "'é𝒳'.length", "''.length", "'abc'[1]", "'é𝒳x'[1]", "'abc'[9]", "'abc'[-1]", "'abc'['a']", "'abc'[null]", "'a,b,,c'.split(',')", "'abc'.split('')", "'abc'.split()", "'é𝒳'.split('')", "''.split('')", "''.split(',')", "'aXbXc'.split('X')", "'aaa'.split('aa')",
    "'abc'.split('abc')", "'a1b1c'.split(1)", "'  a b \\n'.trim()", "'  a　'.trim()", "'​a'.trim()", "'ABC é ÉÀ'.toLowerCase()", "'abc ß é ŉ ﬁ ǰ ΐ և'.toUpperCase()", "'ΑΣ ΑΣΑ Σ ΑΣ. Α­Σ'.toLowerCase()", "'İI'.toLowerCase()", "'ǆ ǅ Ǆ'.toUpperCase()",
    "'abc'.includes('b')", "'abc'.includes('')", "'abc'.includes()", "'abc'.includes('x')", "'a1'.includes(1)", "'null'.includes(null)", "'abc'.startsWith('ab')", "'abc'.startsWith('')", "'abc'.endsWith('bc')", "'abc'.endsWith('abcd')", "'éabc'.indexOf('b')", "'abc'.indexOf('')", "'abc'.indexOf('x')", "'abc'.indexOf()",
    "'aba'.replace('a', 'x')", "'aba'.replace('', 'x')", "'aba'.replace('a')", "'aba'.replace('z', 'x')", "'aba'.replaceAll('a', 'x')", "'aba'.replaceAll('', '-')", "''.replaceAll('', '-')", "'é𝒳'.replaceAll('', '-')", "'aba'.replaceAll('a', '')", "'aaaa'.replaceAll('aa', 'b')", "'aba'.replaceAll('a', 'aa')", "'a1a'.replaceAll(1, 2)",
    "'hello'.slice(1, 3)", "'hello'.slice(-3)", "'é𝒳x'.slice(1)", "'é𝒳x'.slice(0, 2)", "'hello'.slice(3, 1)", "'hello'.slice()", "'5'.padStart(3, '0')", "'5'.padEnd(3)", "'5'.padStart(8, 'abc')", "'5'.padEnd(4, 'é𝒳')", "'5'.padStart(1, 'x')", "'5'.padStart()", "'5'.padStart(-3)", "'5'.padStart(3, '')", "'5'.padStart(3.9, 0)", "'5'.padEnd('9')", "'5'.padStart(0 / 0)",
    "'abc'.nope()", "'abc'.trim", "'abc'.foo", "'abc'.map(x => x)", "'abc'.length.foo", "'a'.concat('b')", "'abc'.charAt(0)",
    # builtins
    "Math.min()", "Math.max()", "Math.min(3, 1, 2)", "Math.max(3, '7', 2)", "Math.max([1, 5, 2])", "Math.min([4], 3, [[1]])", "Math.max(1, 0 / 0)", "Math.min('x')", "Math.max(null, -1)", "Math.min(0, -0)", "Math.floor(-1.5)", "Math.floor('2.7')", "Math.floor()", "Math.ceil(1.2)", "Math.ceil(-0.5)", "Math.abs(-3)", "Math.abs('x')",
    "Math.round(2.5)", "Math.round(-2.5)", "Math.round(0.49999999999999994)", "Math.round(1e20)", "Math.floor(1 / 0)", "Math.PI", "Math.sqrt(4)", "Math.foo(bar)", "Math.length", "Math['min']", "Math", "Math()", "JSON", "Math.min.x", "Math.random()", "Date.now()", "Date.parse('x')", "Date()", "Date", "new Date()", "new Date", "new Date(1, 2)", "new Foo()", "new Foo", "new a.b()", "new (x => x)()", "- new Date()",
    "JSON.stringify({ a: [1, 2.5, 'x\"\\n', null, true], b: {} })", "JSON.stringify({ a: [1], b: {}, c: [] }, 2)", "JSON.stringify({ a: 1 }, null, 2)", "JSON.stringify({ a: 1 }, 0)", "JSON.stringify([1, [2]], 4)", "JSON.stringify()", "JSON.stringify(agent)", "JSON.stringify([x => x, 0 / 0])", "JSON.stringify(1e21)", "JSON.stringify(1e16)", "JSON.stringify(1.5e-9)", "JSON.stringify('é\\0')", "JSON.stringify({ a: 1, a: 2 })",
    "JSON.parse('{\"a\": [1, 2.50, \"x\"], \"b\": null}')", "JSON.parse('[1, 2')", "JSON.parse('')", "JSON.parse()", "JSON.parse('nul')", "JSON.parse(5)", "JSON.parse('{\"a\":1,\"a\":2}')", "JSON.parse('1e400')", "JSON.parse('18446744073709551615')", "JSON.parse('2.7715077941825975e-163')", "JSON.parse({})", "JSON.parse([1])", "JSON.foo()", "JSON.parse", "JSON.parse('[1]')[0]",
    "Array.isArray([])", "Array.isArray({})", "Array.isArray()", "Array.of(1)", "Array(3)", "Object.assign({}, {})", "Object", "Number('12')", "Number('12px')", "Number('')", "Number(' 1\\n')", "Number(null)", "Number(true)", "Number([])", "Number()", "Number('1e999')", "Number('infinity')", "Number('NaN')",
    "String()", "String([1, [2]])", "String({})", "String('x')", "Boolean()", "Boolean([])", "Boolean('')", "Boolean(0 / 0)", "parseInt('42abc')", "parseInt('  -7 ')", "parseInt('3.9')", "parseInt('+5')", "parseInt('-')", "parseInt('abc')", "parseInt(3.7)", "parseInt()", "parseInt(1e21)", "parseInt(' 8')", "parseInt('99999999999999999999999')",
    "parseFloat('3.9.1')", "parseFloat('.5')", "parseFloat('5.')", "parseFloat('.')", "parseFloat('1e5')", "parseFloat('-.5x')", "parseFloat('a')", "parseFloat('--1')", "isNaN('x')", "isNaN(1)", "isNaN()", "isNaN([])", "isNaN('0')",
    # names, members and calls
    "args", "cwd", "cwd.length", "nope", "nope()", "nope.x", "null.x", "null[0]", "null.x()", "(1).x", "(1).x()", "(1)[0]", "true.x", "(1).length", "({}).length", "null.length", "({}).x()", "({ f: x => x }).f(1)", "(({ f: x => x + 1 }).f)(1)", "agent.x", "agent.x()", "agent.length", "(x => x).name",
    "(x => x).trim", "1()", "'a'()", "[]()", "({})()", "null()", "(x => x)(5)", "(x => x)()", "((a, b) => [a, b])(1)", "((a, b) => [a, b])(1, 2, 3)", "(() => 7)(8)", "((a, a) => a)(1, 2)", "(x => { return x })(3)", "(x => { x })(3)", "(() => { })()", "(x => y => x + y)(1)(2)", "[x => x + 1][0](5)",
    "args.a.b", "args[0]", "parallel", "log(1)", "phase('x')", "await log('x')", "[log(1), log(2)]", "true", "false", "null",
    # agents
    "await agent('one')", "agent()", "agent('')", "agent('  \\n')", "agent(null)", "agent(5)", "agent([1, 2])", "agent({})", "agent('x', 5)", "agent('x', null)", "agent('x', [])", "agent('x', 'y')", "agent('x', { labell: 1 })", "agent('x', {})",
    "agent('x', { label: 'L', phase: 'P', model: 'm', effort: 'low', schema: { type: 'object', n: 1 }, timeoutMs: 1500, retries: 1 })", "agent('x', { label: 5, phase: null, model: [1], effort: true, schema: null, timeoutMs: '5', retries: 'x' })",
    "agent('x', { timeoutMs: -5 })", "agent('x', { timeoutMs: 1.9 })", "agent('x', { timeoutMs: 1e30 })", "agent('x', { timeoutMs: 0 / 0 })", "agent('flaky', { retries: 1 })", "agent('flaky', { retries: 2 })", "agent('flaky', { retries: 99 })", "agent('fail', { retries: 99 })", "agent('fail', { retries: 2.9 })", "agent('fail', { retries: -1 })", "agent('stop', { retries: 3 })",
    "agent('fail')", "agent('stop')", "agent('json {\"a\": [1, 2.0, 1e3]}')", "agent('json nope')", "agent('json 5')", "agent('json 2.5')", "agent('json 1e30')", "agent('json null')", "agent('json 18446744073709551615')", "agent('long é')", "agent('long 𝒳y')", "agent('a').length", "(await agent('fail')).x", "(await agent('fail'))[0]", "(await agent('fail')).x()", "[await agent('a'), await agent('b')]",
    "['a', 'b'].map(agent)", "['a'].map(x => agent(x))", "agent(await agent('a'))", "agent('p', { label: '' })", "agent('\"q\"\\n')",
    # fan-out
    "parallel()", "parallel(5)", "parallel([])", "parallel([1])", "parallel([null])", "parallel([agent])", "parallel([() => 1, () => 2])", "parallel([() => agent('a'), () => agent('b'), () => agent('c')])", "parallel([() => agent('fail'), () => agent('b')])", "parallel([() => nope, () => agent('b'), () => nope2])",
    "parallel([() => agent('b'), () => 1 + nope])", "parallel([() => { return parallel([() => agent('a1'), () => agent('a2')]) }, () => agent('b')])", "parallel([() => parallel([() => 1]), () => 2])", "parallel([x => x])", "parallel(['a'].map(x => () => agent(x)))", "parallel(() => 1)",
    "pipeline()", "pipeline(5)", "pipeline([])", "pipeline([1])", "pipeline([], x => x)", "pipeline([], 5)", "pipeline([1], 5)", "pipeline([1, 2], x => x + 1)", "pipeline([1, null, 3], x => x + 1, x => x * 2)", "pipeline(['a', 'b'], agent)", "pipeline(['a', 'b'], x => agent(x), x => agent(`then ${x}`))",
    "pipeline(['a', 'fail', 'b'], x => agent(x), x => agent(`then ${x}`))", "pipeline([1, 2], x => x, nope)", "pipeline([1, 2], x => nope, x => x)", "pipeline([0, ''], x => x, String)", "pipeline([[1, 2]], x => parallel(x.map(y => () => agent(`${y}`))), x => x.length)", "pipeline(['a'], x => null, x => nope)", "pipeline(null, x => x)",
    "[1, 2].map(x => parallel([() => agent(`${x}`)]))", "pipeline([1, 2, 3], x => pipeline([x, x], y => agent(`${y}`), y => y.length))",
]

# Whole bodies.
BODIES: list[str] = [
    "", ";", ";;;", "return", "return;", "return\n1", "return 1; return 2", "log(1)", "1\n2\n3", "break", "continue", "if (1) { break }\nreturn 5", "const f = () => { break }\nreturn [f()]", "const f = () => { if (1) { continue } return 1 }\nreturn [f()]",
    "const a = 1\nconst a = 2\nreturn a", "let a = 1\na = 2\nreturn a", "a = 1", "const a = a", "const a = 1\na = 2\nreturn a", "return b\nconst b = 1", "const agent = 5\nreturn agent", "const meta = 5\nreturn meta", "return meta", "const args = [1]\nreturn args",
    "const a = 1\nif (a) { const a = 2; log(a) }\nreturn a", "const a = 1\nif (a) { log(a); const a = 2; log(a) }\nreturn a", "const a = 1\nif (a) { a = 5 }\nreturn a", "if (0) { return 1 } else { return 2 }", "if (0) return 1; else return 2", "if (0) return 1; else if (1) return 2; else return 3", "if (1) const x = 5\nreturn x",
    "const out = []\nfor (const x of [1, 2, 3]) { if (x === 2) { continue } out.push(x) }\nreturn out", "const out = []\nfor (const x of [1, 2, 3]) { if (x === 2) { break } out.push(x) }\nreturn out", "for (const x of [1, 2, 3]) { if (x === 2) { return x } }", "for (const x of 5) { }", "for (const x of 'abc') { }", "for (const x of null) log(x)", "for (const x of {}) { }",
    "const l = [1, 2]\nfor (const x of l) { l.push(x); log(x) }\nreturn l", "const l = [1, 2]\nreturn l.map(x => l.push(x))", "for (const x of [1, 2]) { for (const y of [3, 4, 5]) { if (y === 4) { break } log(`${x}${y}`) } }", "for (const x of [1, 2]) for (const y of [3, 4]) { if (y === 3) continue; log(x + y) }", "for (let x of [1]) { x = 2; log(x) }", "for (const x of [1]) { const x = 2; log(x) }\nreturn x",
    "let i = 0\nwhile (i < 3) { i = i + 1 }\nreturn i", "let i = 0\nwhile (true) { i = i + 1; if (i > 5) { break } }\nreturn i", "let i = 0\nwhile (i < 5) { i = i + 1; if (i === 2) { continue } log(i) }", "let i = 0\nwhile (true) { const j = i; i = j + 1; if (j === 3) { return j } }", "while (0) log(1)\nreturn 1", "let i = 0\nwhile (i < 3) i = i + 1\nreturn i", "while (nope) { }",
    "let i = 0\nwhile (i < 2) { let k = 0; while (true) { k = k + 1; if (k > 2) { break } if (k === 1) { continue } log(k) } i = i + 1 }\nreturn i",
    "const o = { a: 1 }\no.a = 2\no.b = 3\no['c d'] = 4\no[1] = 5\no[null] = 6\nreturn o", "const o = { a: 1, a: 2 }\no.a = 3\nreturn [o, o.a]", "const a = [1, 2]\na[0] = 9\nreturn a", "const a = [1]\na[1] = 2", "const a = [1]\na[-1] = 2", "const a = [1]\na[0.5] = 2", "const a = [1]\na[1e30] = 2", "const a = [1]\na[0 / 0] = 1", "const a = [1]\na['0'] = 2", "const a = [1]\na.x = 2",
    "null.x = 1", "const a = null\na.b = 1", "const a = 'x'\na[0] = 'y'", "const a = 5\na[0] = 1", "agent.x = 1", "Math.x = 1", "Math['x'] = 1", "(x => x).a = 1", "nope.a = 1", "nope[0] = 1", "const a = [[1]]\na[0][0] = 5\nreturn a", "const o = { a: { b: 1 } }\no.a.b = 2\nreturn o", "const o = {}\no.x = nope", "const o = {}\nnope.x = nope2",
    "const add = a => b => a + b\nreturn add(1)(2)", "let n = 0\nconst inc = () => { n = n + 1; return n }\ninc()\ninc()\nreturn [n, inc()]", "const f = () => x\nconst x = 5\nreturn f()", "const f = () => x\nreturn f()", "const fact = n => n < 2 ? 1 : n * fact(n - 1)\nreturn [fact(5), fact(20), fact(25)]", "const f = x => f(x)\nreturn f(1)", "const f = n => n === 0 ? 0 : f(n - 1)\nreturn f(62)", "const f = n => n === 0 ? 0 : f(n - 1)\nreturn f(63)",
    "const f = n => n === 0 ? 0 : [n].map(x => f(x - 1))\nreturn f(31)", "const f = n => n === 0 ? 0 : [n].map(x => f(x - 1))\nreturn f(32)", "const a = []\nconst f = x => a.push(x)\n[1, 2].map(f)\nreturn a", "const fs = [1, 2, 3].map(n => () => n)\nreturn fs.map(f => f())", "const f = (a, b) => { a = a + 1; return [a, b] }\nreturn f(1)",
    "const a = { b: 1 }\nconst c = a\nc.b = 2\nreturn a", "const f = o => { o.x = 1 }\nconst o = {}\nf(o)\nreturn o", "const files = ['a']\nreturn { files }", "const x = 1\nconst y = { x, z: x }\nreturn y", "return { nope }",
    "const a = 5\n(1 + 2)\nreturn a", "const a = 5\n[1].map(log)\nreturn a", "const a = 'x'\n`t`\nreturn a", "return 1 +\n2", "return [\n1,\n2,\n]", "const a = 1; const b = 2; return a + b", "const f = x =>\n  x + 1\nreturn f(1)", "const v = 1\n  ? 2\n  : 3\nreturn v", "log(1) log(2)", "/* a */ return /* b */ 1 // c", "return 1 // no newline", " return 1", "\u000creturn 1", "\r\nreturn 1\r\n", "return a.\nb",
    "phase('One')\nawait agent('a')\nphase('Two')\nawait agent('b')\nphase('One')\nawait agent('c')\nphase('  Two  ')\nawait agent('d')", "phase()", "phase('')", "phase('  ')", "phase(5)\nawait agent('x')", "phase(null)", "phase('A')\nphase('B')\nawait agent('x', { phase: 'A' })\nreturn 1", "log()\nlog(null)\nlog({})\nlog([1, [2, 3]])\nlog('a', 'b')", "const t = 'dyn'\nphase(t)\nphase(`x${1}`)\nphase('lit')",
    "const r = await parallel([() => { phase('P1'); return agent('a') }, () => { phase('P2'); return agent('b') }])\nawait agent('c')\nreturn r", "const r = await pipeline([1, 2], n => { log(`s${n}`); return agent(`${n}`) }, a => { log(a); return a })\nreturn r", "await agent('a')\nreturn nope", "await parallel([() => agent('a'), () => nope])\nlog('never')", "const x = await parallel([() => agent('a'), () => agent('stop')])\nreturn x.filter(Boolean)",
    "const found = await agent('json {\"files\": [\"a.rs\", \"b.rs\"]}', { schema: { type: 'object' } })\nconst audits = await pipeline(found.files, file => agent(`Audit ${file}`, { label: file }))\nreturn audits.filter(Boolean)", "for (const x of args) { log(x) }", "return args.length", "const l = []\nl.push(l)\nreturn 1", "const o = {}\no.f = () => o\nreturn o.f().f().f === o.f",
    "if (await agent('a')) { await agent('b') } else { await agent('c') }\nreturn 1", "await parallel([() => agent('x'), 5])", "const go = async => async", "const l = [3, 1, 2]\nconst s = l.sort()\nreturn [l, s, l.reverse(), l]", "const text = 'a\\nb'\nreturn text.split('\\n').map(x => x.toUpperCase()).join('+')", "agent('a') && agent('b')\nagent('fail') || agent('c')", "const f = agent\nreturn f('x')", "const p = parallel\nreturn p([() => 1])",
    "const n = 1\nn.x = 1", "return ((((((1))))))", "return -(-(-1))", "return `${args}`", "return [1, 2, 3].map(x => { if (x === 2) { return } return x })", "return Object.entries({ a: 1, b: 2 }).map(e => `${e[0]}=${e[1]}`).join('&')", "const m = Math\nreturn m.max(1, 2)", "const k = 'max'\nreturn Math[k]",
]

# Bodies with options: limits, arguments, a run that is stopped before it starts, several workers.
WITH_OPTIONS: list[tuple[dict[str, object], str]] = [
    ({"args": [1, 2, 3]}, "return args.map(x => x + 1)"),
    ({"args": {"issues": [{"id": 1}, {"id": 2.5}], "é": None}}, "return [args, args.issues.length, args.nope, Object.keys(args)]"),
    ({"args": "text"}, "return args.toUpperCase()"),
    ({"args": 18446744073709551615}, "return args"),
    ({"fanout": 2}, "return parallel([() => 1, () => 2, () => 3])"),
    ({"fanout": 2}, "return pipeline([1, 2, 3], x => x)"),
    ({"fanout": 2}, "return pipeline([1, 2, 3])"),
    ({"fanout": 2}, "return pipeline([1, 2], x => x)"),
    ({"fanout": 0}, "return pipeline([1, 2], x => x)"),
    ({"agents": 2}, "return [await agent('a'), await agent('b'), await agent('c')]"),
    ({"agents": 2}, "return parallel([() => agent('a'), () => agent('b'), () => agent('c'), () => agent('d')])"),
    ({"agents": 0}, "return [await agent('a'), await agent('b')]"),
    ({"steps": 0}, "while (true) { }"),
    ({"steps": 1000}, "while (true) { const a = 1 }"),
    ({"steps": 1001}, "while (true) { const a = 1 }"),
    ({"steps": 1002}, "while (true) { const a = 1 }"),
    ({"steps": 1003}, "while (true) { const a = 1 }"),
    ({"steps": 1004}, "while (true) { const a = 1 }"),
    *[({"steps": 1000 + i}, "const f = (a, b) => { return [a, `${b}x`, { c: a }] }\nlet i = 0\nwhile (true) { i = i + 1; if (i > 2 && !null) { f(i, -i)[0] } else { log(await i ? 1 : 2) } for (const q of [1, 2]) { q === 1 || Math.max(q) } }") for i in range(0, 60)],
    ({"stopped": True}, "log(1)\nreturn 1"),
    ({"stopped": True}, ""),
    ({"stopped": True, "steps": 0}, "return await agent('a')"),
    ({"concurrency": 0}, "return parallel([() => agent('a'), () => agent('b')])"),
    ({"concurrency": 4}, "return parallel([1, 2, 3, 4, 5, 6, 7, 8, 9].map(n => () => agent(`${n}`)))"),
    ({"concurrency": 99}, "return parallel([1, 2, 3, 4, 5, 6, 7, 8, 9].map(n => () => agent(n % 3 ? `${n}` : 'fail')))"),
    ({"concurrency": 8, "args": list(range(200))}, "return (await pipeline(args, n => agent(`check ${n}`), a => a.length)).length"),
]

METAS: list[str] = [
    "export const meta = { name: ' n ', description: ' d ', phases: ['A', { title: 'B' }, { title: 5 }, 6, null, '', { name: 'x' }] }\nphase('A')\nphase('C')\nreturn 1",
    "return 5\nexport const meta = { name: 'late', description: 'd', }",
    "export const meta = { name: 'a', name: 'b', description: 'd', phases: 'no' }\nreturn meta",
    "export const meta = { 'name': 'q', \"description\": 'd', extra: [1.5, true, null, { deep: [] }] }\nreturn meta.extra",
    "export const meta = { name: 'n', description: 'd' };const a = 1;return a",
    "if (1) { export const meta = { name: 'n', description: 'd' } }\nreturn 1",
    "const out = await parallel([() => agent('a'), agent('b'), () => { agent('c'); if (1) { agent('d') } }], agent('e'))\nexport const meta = { name: 'n', description: 'd' }",
    "const f = () => agent('a')\nexport const meta = { name: 'n', description: 'd' }",
    "while (agent('fail')) { log(1) }\nfor (const x of [agent('b')]) { log(x) }\nexport const meta = { name: 'n', description: 'd' }",
    "const f = x => x\n[1].map(f)\nawait agent('a', { label: `${agent('b')}` })\nexport const meta = { name: 'n', description: 'd' }",
    "const g = () => { while (0) { const h = () => { return { a: [agent('x')] } } } }\nexport const meta = { name: 'n', description: 'd' }",
]

WORDS: list[str] = ["a", "b", "c", "i", "list", "f", "g", "args"] * 4 + ["nope", "x"]
LITERALS: list[str] = ["0", "1", "2", "3.5", "1e21", "''", "'x'", "'a b'", "'é'", "'12'", "true", "false", "null", "[]", "{}"]
METHODS: list[str] = ["map", "filter", "find", "some", "every", "join", "slice", "includes", "indexOf", "concat", "flat", "reverse", "sort", "push", "split", "trim", "toUpperCase", "replace", "replaceAll", "padStart", "startsWith", "length", "x"]
BINARY: list[str] = ["+", "-", "*", "/", "%", "===", "!==", "<", "<=", ">", ">=", "&&", "||", "??"]
FUNCTIONS: list[str] = ["String", "Number", "Boolean", "parseInt", "parseFloat", "isNaN", "Math.max", "Math.min", "Math.floor", "Math.round", "JSON.stringify", "JSON.parse", "Object.keys", "Object.values", "Object.entries", "Array.isArray", "f", "g", "agent", "log"]


def expression(rng: random.Random, depth: int) -> str:
    if depth <= 0 or rng.random() < 0.15:
        return rng.choice(WORDS) if rng.random() < 0.6 else rng.choice(LITERALS)

    def inner() -> str:
        return expression(rng, depth - 1)

    match rng.randrange(14):
        case 0 | 1:
            return f"{inner()} {rng.choice(BINARY)} {inner()}"
        case 2:
            return f"({inner()})"
        case 3:
            return f"[{', '.join(inner() for _ in range(rng.randrange(4)))}]"
        case 4:
            return "{ " + ", ".join(f"{rng.choice(WORDS)}: {inner()}" for _ in range(rng.randrange(3))) + " }"
        case 5:
            return f"({inner()}).{rng.choice(METHODS)}({', '.join(inner() for _ in range(rng.randrange(3)))})"
        case 6:
            return f"({inner()}).{rng.choice(METHODS)}({rng.choice(['x', '(x, i)', '()'])} => {inner()})"
        case 7:
            return f"{rng.choice(FUNCTIONS)}({', '.join(inner() for _ in range(rng.randrange(3)))})"
        case 8:
            return f"{inner()} ? {inner()} : {inner()}"
        case 9:
            return f"{rng.choice(['!', '-', 'await '])}{inner()}"
        case 10:
            return f"`t${{{inner()}}}{rng.choice(['', ' u', '${1}'])}`"
        case 11:
            return f"({inner()})[{inner()}]"
        case 12:
            stage = f"x => {rng.choice(['agent(`${x}`)', inner()])}"
            return f"await pipeline([{inner()}, {inner()}], {stage}, y => {inner()})"
        case _:
            return f"await parallel([() => agent('p{rng.randrange(9)}'), () => {inner()}])"


def statement(rng: random.Random, depth: int) -> str:
    def block() -> str:
        return "{ " + "; ".join(statement(rng, depth - 1) for _ in range(rng.randrange(3))) + " }"

    simple = depth <= 0
    match rng.randrange(4 if simple else 9):
        case 0:
            return f"const {rng.choice(WORDS)} = {expression(rng, 2)}"
        case 1:
            return f"{rng.choice(WORDS)} = {expression(rng, 2)}"
        case 2:
            return f"log({expression(rng, 2)})"
        case 3:
            return f"{rng.choice(WORDS)}{rng.choice(['.x', '[0]', '[i]'])} = {expression(rng, 1)}"
        case 4:
            return f"if ({expression(rng, 1)}) {block()} else {block()}"
        case 5:
            return f"for (const {rng.choice(WORDS)} of {expression(rng, 2)}) {block()}"
        case 6:
            return f"while (i < {rng.randrange(4)}) {{ i = i + 1; {statement(rng, depth - 1)} }}"
        case 7:
            return rng.choice(["break", "continue", f"return {expression(rng, 1)}", "phase('Q')"])
        case _:
            return f"const {rng.choice(['f', 'g'])} = ({rng.choice(['', 'a', 'a, b'])}) => {rng.choice([block(), expression(rng, 2)])}"


def damaged(rng: random.Random, source: str) -> str:
    """Removes, repeats or swaps a few pieces, so that the parser meets errors in odd places."""
    for _ in range(rng.randrange(1, 4)):
        at = rng.randrange(len(source))
        end = min(len(source), at + rng.randrange(1, 4))
        source = source[:at] + rng.choice(["", source[at:end] * 2, rng.choice("(){}[]`'\";,.=+-!?:$\n\\é/")]) + source[end:]
    return source


def main() -> None:
    count = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    rng = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
    cases: list[tuple[dict[str, object], str]] = [({}, source) for source in REFUSED + METAS]
    cases += [({}, HEADER + body) for body in REFUSED_BODIES + BODIES]
    cases += [({}, f"{HEADER}return {value}") for value in VALUES]
    cases += [({}, f"{HEADER}const v = {value}\nreturn [`${{v}}`, v]") for value in VALUES if not value.startswith("{")]
    cases += [(options, HEADER + body) for options, body in WITH_OPTIONS]
    for _ in range(count):
        lines = ["const list = [1, 'b', null, { a: 2 }]", "let i = 0", "const a = 'a1'", "const b = { x: 1, a: [2] }", "const c = 7", "const f = x => x", "const g = (a, b) => `${a}${b}`"]
        lines += [statement(rng, 2) for _ in range(rng.randrange(1, 6))]
        source = HEADER + "\n".join(lines) + f"\nreturn {expression(rng, 2)}"
        cases.append(({"steps": 20000, "args": [1, "z"]}, damaged(rng, source) if rng.random() < 0.5 else source))
    print("".join(f"\n=== {i} {json.dumps(options)}\n{source}" for i, (options, source) in enumerate(cases)), end="")


main()
