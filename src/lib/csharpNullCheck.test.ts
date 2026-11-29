import { describe, expect, it } from "vitest";
import { declaresValueType, hoverValueType, nullableType, typeNameOf } from "./csharpNullCheck";

const hover = (sig: string) => "```csharp\n" + sig + "\n```\n  \nSome docs.";

describe("nullableType", () => {
  it("knows value types, nullables and arrays", () => {
    for (const t of ["int", "(int a, Foo b)", "int*"]) expect(nullableType(t), t).toBe("no");
    for (const t of ["UnityEngine.Vector3", "KeyValuePair<string, Foo>", "ParticleSystem.MainModule", "Entity"]) expect(nullableType(t), t).toBe("unlikely");
    for (const t of ["string", "int?", "Vector3[]", "int[,]", "List<int>?"]) expect(nullableType(t), t).toBe("yes");
    for (const t of ["TMPro.TMP_Text", "List<int>", "Enemy"]) expect(nullableType(t), t).toBe("likely");
  });
  it("names the type to look up", () => {
    expect(typeNameOf("TMPro.TMP_Text")).toBe("TMP_Text");
    expect(typeNameOf("Game.Pool<UI.Item>")).toBe("Pool");
  });
});

describe("declaresValueType", () => {
  it("reads the declaration of the type", () => {
    expect(declaresValueType("public readonly struct Cell : IEquatable<Cell>", "Grid.Cell")).toBe(true);
    expect(declaresValueType("public record struct Cell(int X)", "Cell")).toBe(true);
    expect(declaresValueType("enum State", "State")).toBe(true);
    expect(declaresValueType("public sealed class Entity", "Entity")).toBe(false);
    expect(declaresValueType("public delegate void Done(int x)", "Done")).toBe(false);
    // A type parameter is declared in its type's header.
    expect(declaresValueType("public struct Box<T>", "T")).toBeNull();
  });
});

describe("hoverValueType", () => {
  it("reads variables, fields and properties", () => {
    expect(hoverValueType(hover("(field) TMP_Text Title.subText"))).toBe("TMP_Text");
    expect(hoverValueType(hover("(local variable) Dictionary<string, int> d"))).toBe("Dictionary<string, int>");
    expect(hoverValueType(hover("(parameter) string? content"))).toBe("string?");
    expect(hoverValueType(hover("Transform Component.transform { get; }"))).toBe("Transform");
    expect(hoverValueType(hover("static Camera Camera.main { get; }"))).toBe("Camera");
  });
  it("reads csharp-ls's, which has no kinds", () => {
    expect(hoverValueType(hover("TMP_Text Title.subText"))).toBe("TMP_Text");
    expect(hoverValueType(hover("List<Dictionary<string, int>> l"))).toBe("List<Dictionary<string, int>>");
    expect(hoverValueType(hover("(int a, Entity b) C.tup"))).toBe("(int a, Entity b)");
    expect(hoverValueType(hover("event Action C.ev"))).toBe("Action");
    for (const s of ["Entity", "string C.Get(int a)"]) expect(hoverValueType(hover(s)), s).toBeNull();
  });
  it("leaves out what has no value to check", () => {
    for (const s of ["class UnityEngine.Debug", "namespace UnityEngine", "void Debug.Log(object message)", "(constant) int A.B = 1", "(extension) void X.Go()", "enum Foo", "T in List<T>", "int A.B { set; }"]) expect(hoverValueType(hover(s)), s).toBeNull();
  });
});
