// Which expressions Alt+Enter offers to check for null: those whose type can
// be. The checks themselves come from syntax.rs; the type from the file or,
// for what is declared elsewhere, from Roslyn's hover.

// Value types of C#, the BCL and Unity; the project's own are looked up.
const VALUE_TYPES = new Set(
  (
    "bool byte sbyte char decimal double float int uint long ulong short ushort nint nuint void " +
    "Boolean Byte SByte Char Decimal Double Single Int32 UInt32 Int64 UInt64 Int16 UInt16 IntPtr UIntPtr Half Int128 UInt128 " +
    "DateTime DateTimeOffset DateOnly TimeOnly TimeSpan Guid Index Range Span ReadOnlySpan Memory ReadOnlyMemory ArraySegment " +
    "KeyValuePair ValueTuple ValueTask CancellationToken CancellationTokenRegistration GCHandle BigInteger Complex DayOfWeek " +
    "Vector2 Vector3 Vector4 Vector2Int Vector3Int Quaternion Matrix4x4 Color Color32 Rect RectInt Bounds BoundsInt Ray Ray2D " +
    "RaycastHit RaycastHit2D Plane LayerMask Touch Pose Scene Resolution ContactPoint ContactPoint2D JointMotor JointSpring " +
    "ParticleSystem.MainModule ParticleSystem.EmissionModule ParticleSystem.ShapeModule AnimatorStateInfo AnimatorClipInfo " +
    "AnimatorTransitionInfo Keyframe GradientColorKey GradientAlphaKey RenderTextureDescriptor WheelHit NavMeshHit KeyCode " +
    "float2 float3 float4 int2 int3 int4 bool2 bool3 bool4 quaternion float2x2 float3x3 float4x4 Entity " +
    "NativeArray NativeList NativeSlice JobHandle UniTask UniTaskVoid InputAction.CallbackContext"
  ).split(" "),
);

const KEYWORD_VALUE = /^(bool|s?byte|char|decimal|double|float|u?int|u?long|u?short|nu?int|void)$/;

export type Nullable = "yes" | "no" | "likely" | "unlikely";

/**
 * Whether a type as written can be null. "likely" may still be a struct or an
 * enum, "unlikely" a class named like a well-known struct (`Entity`): only its
 * declaration tells (`declaresValueType`).
 */
export function nullableType(type: string): Nullable {
  const t = type.trim().replace(/^global::/, "");
  if (!t) return "no";
  if (t.endsWith("?") || t.endsWith("]")) return "yes";
  if (t.endsWith("*") || t.startsWith("(")) return "no";
  if (t === "string" || t === "object" || t === "dynamic") return "yes";
  // `List<Enemy>` is `List`; a nested type also goes by its outer one (`ParticleSystem.MainModule`).
  const name = t.replace(/<.*$/s, "");
  const parts = name.split(".");
  if (VALUE_TYPES.has(parts[parts.length - 1]) || VALUE_TYPES.has(parts.slice(-2).join("."))) return KEYWORD_VALUE.test(name) ? "no" : "unlikely";
  return "likely";
}

/** Whether a declaration's header (`public readonly struct Cell`) is of the struct or enum `type`; null when it is of something else. */
export function declaresValueType(header: string, type: string): boolean | null {
  const m = new RegExp(`\\b(class|struct|interface|enum|record|delegate)\\s+${typeNameOf(type)}\\b`).exec(header);
  if (m) return m[1] === "struct" || m[1] === "enum";
  // `delegate void Done(…)`.
  return /\bdelegate\s/.test(header) ? false : null;
}

/** The last name of a type: `UI.Stats<int>` → `Stats`. */
export function typeNameOf(type: string): string {
  return type.trim().replace(/<.*$/s, "").split(".").pop()!;
}

/**
 * The type of what the server's hover describes, when it is a variable or member
 * with a value: `(field) TMP_Text Title.subText` (Roslyn), `TMP_Text
 * Title.subText` (csharp-ls) → `TMP_Text`. Null for types, namespaces,
 * methods and constants.
 */
export function hoverValueType(hover: string): string | null {
  const code = /^```csharp\r?\n([\s\S]*?)\r?\n```/.exec(hover)?.[1] ?? hover;
  let sig = code.split(/\r?\n/)[0].trim();
  const kind = /^\(([\w ]+)\)\s*/.exec(sig);
  if (kind) {
    if (!/^(field|local variable|parameter|range variable)$/.test(kind[1])) return null;
    sig = sig.slice(kind[0].length);
  }
  sig = sig.replace(/^((event|readonly|static|ref|in|out|params|scoped|this|required|volatile) )+/, "");
  if (/^(class|struct|record|interface|enum|delegate|namespace|const) /.test(sig)) return null;
  // The type, then the name: spaces inside brackets belong to the type.
  let depth = 0;
  for (let i = 0; i < sig.length; i++) {
    const c = sig[i];
    if (c === "<" || c === "(" || c === "[") depth++;
    else if (c === ">" || c === ")" || c === "]") depth--;
    else if (c === " " && depth === 0) {
      const rest = sig.slice(i + 1);
      // A property to set only; a method (`void A.Go()`) or a type parameter (`T in List<T>`).
      const accessors = /\{([^}]*)\}\s*$/.exec(rest);
      if (accessors && !/\bget;/.test(accessors[1])) return null;
      if (!accessors && (/[(]/.test(rest) || /^in /.test(rest))) return null;
      return sig.slice(0, i);
    }
  }
  return null;
}
