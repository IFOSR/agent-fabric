"use strict";
var __create = Object.create;
var __defProp = Object.defineProperty;
var __getOwnPropDesc = Object.getOwnPropertyDescriptor;
var __getOwnPropNames = Object.getOwnPropertyNames;
var __getProtoOf = Object.getPrototypeOf;
var __hasOwnProp = Object.prototype.hasOwnProperty;
var __export = (target, all) => {
  for (var name in all)
    __defProp(target, name, { get: all[name], enumerable: true });
};
var __copyProps = (to, from, except, desc) => {
  if (from && typeof from === "object" || typeof from === "function") {
    for (let key of __getOwnPropNames(from))
      if (!__hasOwnProp.call(to, key) && key !== except)
        __defProp(to, key, { get: () => from[key], enumerable: !(desc = __getOwnPropDesc(from, key)) || desc.enumerable });
  }
  return to;
};
var __toESM = (mod, isNodeMode, target) => (target = mod != null ? __create(__getProtoOf(mod)) : {}, __copyProps(
  // If the importer is in node compatibility mode or this is not an ESM
  // file that has been converted to a CommonJS file using a Babel-
  // compatible transform (i.e. "__esModule" has not been set), then set
  // "default" to the CommonJS "module.exports" for node compatibility.
  isNodeMode || !mod || !mod.__esModule ? __defProp(target, "default", { value: mod, enumerable: true }) : target,
  mod
));
var __toCommonJS = (mod) => __copyProps(__defProp({}, "__esModule", { value: true }), mod);

// af-extension.ts
var af_extension_exports = {};
__export(af_extension_exports, {
  default: () => afExtension
});
module.exports = __toCommonJS(af_extension_exports);
var import_node_http = __toESM(require("node:http"));

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/memory.mjs
var memory_exports = {};
__export(memory_exports, {
  Assign: () => Assign,
  Clone: () => Clone,
  Create: () => Create,
  Discard: () => Discard,
  Metrics: () => Metrics,
  Update: () => Update
});

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/metrics.mjs
var Metrics = {
  assign: 0,
  create: 0,
  clone: 0,
  discard: 0,
  update: 0
};

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/guard/guard.mjs
var guard_exports = {};
__export(guard_exports, {
  CodePointCount: () => CodePointCount2,
  Counted: () => Counted,
  Entries: () => Entries,
  EntriesRegExp: () => EntriesRegExp,
  Every: () => Every,
  EveryAll: () => EveryAll,
  GraphemeCount: () => GraphemeCount2,
  HasPropertyKey: () => HasPropertyKey,
  IsArray: () => IsArray,
  IsBigInt: () => IsBigInt,
  IsBoolean: () => IsBoolean,
  IsClassInstance: () => IsClassInstance,
  IsConstructor: () => IsConstructor,
  IsDeepEqual: () => IsDeepEqual,
  IsEqual: () => IsEqual,
  IsFunction: () => IsFunction,
  IsGreaterEqualThan: () => IsGreaterEqualThan,
  IsGreaterThan: () => IsGreaterThan,
  IsInteger: () => IsInteger,
  IsLessEqualThan: () => IsLessEqualThan,
  IsLessThan: () => IsLessThan,
  IsMaxLength: () => IsMaxLength2,
  IsMinLength: () => IsMinLength2,
  IsMultipleOf: () => IsMultipleOf,
  IsNull: () => IsNull,
  IsNumber: () => IsNumber,
  IsObject: () => IsObject,
  IsObjectNotArray: () => IsObjectNotArray,
  IsString: () => IsString,
  IsSymbol: () => IsSymbol,
  IsUndefined: () => IsUndefined,
  IsUnsafePropertyKey: () => IsUnsafePropertyKey,
  IsValueLike: () => IsValueLike,
  Keys: () => Keys,
  ShiftLeft: () => ShiftLeft,
  Some: () => Some,
  SomeAll: () => SomeAll,
  Symbols: () => Symbols,
  Values: () => Values
});

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/guard/unicode/unicode_segment.mjs
function IsBetween(value, min, max) {
  return value >= min && value <= max;
}
function IsZeroWidthJoiner(value) {
  return value === 8205;
}
function IsRegionalIndicator(value) {
  return IsBetween(value, 127462, 127487);
}
function IsVariationSelector(value) {
  return IsBetween(value, 65024, 65039);
}
function IsCombiningMark(value) {
  return IsBetween(value, 768, 879) || IsBetween(value, 6832, 6911) || IsBetween(value, 7616, 7679) || IsBetween(value, 65056, 65071);
}
function CodePointLength(value) {
  return value > 65535 ? 2 : 1;
}
function ConsumeModifiers(value, index) {
  while (index < value.length) {
    const point = value.codePointAt(index);
    if (IsCombiningMark(point) || IsVariationSelector(point)) {
      index += CodePointLength(point);
    } else {
      break;
    }
  }
  return index;
}
function NextGraphemeClusterIndex(value, clusterStart) {
  const startCP = value.codePointAt(clusterStart);
  let clusterEnd = clusterStart + CodePointLength(startCP);
  clusterEnd = ConsumeModifiers(value, clusterEnd);
  while (clusterEnd < value.length - 1 && IsZeroWidthJoiner(value.codePointAt(clusterEnd))) {
    const nextCP = value.codePointAt(clusterEnd + 1);
    clusterEnd += 1 + CodePointLength(nextCP);
    clusterEnd = ConsumeModifiers(value, clusterEnd);
  }
  if (IsRegionalIndicator(startCP) && clusterEnd < value.length && IsRegionalIndicator(value.codePointAt(clusterEnd))) {
    clusterEnd += CodePointLength(value.codePointAt(clusterEnd));
  }
  return clusterEnd;
}
function GraphemeCount(value) {
  let count = 0, index = 0;
  while (index < value.length) {
    index = NextGraphemeClusterIndex(value, index);
    count++;
  }
  return count;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/guard/unicode/unicode.mjs
function CodePointCount(value) {
  let result2 = 0, index = 0, prev = 0;
  while (index < value.length) {
    const next = value.charCodeAt(index++) >> 10;
    result2 += +((prev << 8 | next) !== 13879);
    prev = next;
  }
  return result2;
}
function IsMaxLength(value, maxLength) {
  return value.length <= maxLength || value.length <= maxLength << 1 && CodePointCount(value) <= maxLength;
}
function IsMinLength(value, minLength) {
  return value.length >= minLength << 1 || value.length >= minLength && CodePointCount(value) >= minLength;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/guard/guard.mjs
function IsArray(value) {
  return Array.isArray(value);
}
function IsBigInt(value) {
  return IsEqual(typeof value, "bigint");
}
function IsBoolean(value) {
  return IsEqual(typeof value, "boolean");
}
function IsConstructor(value) {
  if (IsUndefined(value) || !IsFunction(value))
    return false;
  const result2 = Function.prototype.toString.call(value);
  if (/^class\s/.test(result2))
    return true;
  if (/\[native code\]/.test(result2))
    return true;
  return false;
}
function IsFunction(value) {
  return IsEqual(typeof value, "function");
}
function IsInteger(value) {
  return Number.isInteger(value);
}
function IsNull(value) {
  return IsEqual(value, null);
}
function IsNumber(value) {
  return Number.isFinite(value);
}
function IsObjectNotArray(value) {
  return IsObject(value) && !IsArray(value);
}
function IsObject(value) {
  return IsEqual(typeof value, "object") && !IsNull(value);
}
function IsString(value) {
  return IsEqual(typeof value, "string");
}
function IsSymbol(value) {
  return IsEqual(typeof value, "symbol");
}
function IsUndefined(value) {
  return IsEqual(value, void 0);
}
function IsEqual(left, right) {
  return left === right;
}
function IsGreaterThan(left, right) {
  return left > right;
}
function IsLessThan(left, right) {
  return left < right;
}
function IsLessEqualThan(left, right) {
  return left <= right;
}
function IsGreaterEqualThan(left, right) {
  return left >= right;
}
function IsMultipleOf(dividend, divisor) {
  if (IsBigInt(dividend) || IsBigInt(divisor)) {
    return BigInt(dividend) % BigInt(divisor) === 0n;
  }
  const tolerance = 1e-10;
  if (!IsNumber(dividend))
    return true;
  if (IsInteger(dividend) && 1 / divisor % 1 === 0)
    return true;
  const mod = dividend % divisor;
  return Math.min(Math.abs(mod), Math.abs(mod - divisor), Math.abs(mod + divisor)) < tolerance;
}
function IsClassInstance(value) {
  if (!IsObject(value))
    return false;
  const proto = globalThis.Object.getPrototypeOf(value);
  if (IsNull(proto))
    return false;
  return IsEqual(typeof proto.constructor, "function") && !(IsEqual(proto.constructor, globalThis.Object) || IsEqual(proto.constructor.name, "Object"));
}
function IsValueLike(value) {
  return IsBigInt(value) || IsBoolean(value) || IsNull(value) || IsNumber(value) || IsString(value) || IsUndefined(value);
}
function GraphemeCount2(value) {
  return GraphemeCount(value);
}
function CodePointCount2(value) {
  return CodePointCount(value);
}
function IsMaxLength2(value, maxLength) {
  return IsMaxLength(value, maxLength);
}
function IsMinLength2(value, minLength) {
  return IsMinLength(value, minLength);
}
function Every(value, offset, callback) {
  return value.every((item, index) => index < offset || callback(item, index));
}
function EveryAll(value, offset, callback) {
  let result2 = true;
  value.forEach((item, index) => {
    if (index >= offset && !callback(item, index))
      result2 = false;
  });
  return result2;
}
function Some(value, callback) {
  return value.some((value2, index) => callback(value2, index));
}
function SomeAll(value, callback) {
  let result2 = false;
  value.forEach((item, index) => {
    if (callback(item, index))
      result2 = true;
  });
  return result2;
}
function Counted(value, callback) {
  return value.reduce((result2, value2, index) => callback(value2, index) ? ++result2 : result2, 0);
}
function ShiftLeft(array, true_, false_) {
  return IsEqual(array.length, 0) ? false_() : true_(array[0], array.slice(1));
}
function IsUnsafePropertyKey(key) {
  return IsEqual(key, "__proto__") || IsEqual(key, "constructor") || IsEqual(key, "prototype");
}
function HasPropertyKey(value, key) {
  return IsUnsafePropertyKey(key) ? Object.prototype.hasOwnProperty.call(value, key) : key in value;
}
function EntriesRegExp(value) {
  return Keys(value).map((key) => [new RegExp(`^${key}$`), value[key]]);
}
function Entries(value) {
  return Object.entries(value);
}
function Keys(value) {
  return Object.getOwnPropertyNames(value);
}
function Symbols(value) {
  return Object.getOwnPropertySymbols(value);
}
function Values(value) {
  return Object.values(value);
}
function DeepEqualObject(left, right) {
  if (!IsObject(right))
    return false;
  const keys = Keys(left);
  return IsEqual(keys.length, Keys(right).length) && keys.every((key) => IsDeepEqual(left[key], right[key]));
}
function DeepEqualArray(left, right) {
  return IsArray(right) && IsEqual(left.length, right.length) && left.every((_, index) => IsDeepEqual(left[index], right[index]));
}
function IsDeepEqual(left, right) {
  return IsArray(left) ? DeepEqualArray(left, right) : IsObject(left) ? DeepEqualObject(left, right) : IsEqual(left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/settings/settings.mjs
var settings_exports = {};
__export(settings_exports, {
  Get: () => Get,
  Reset: () => Reset,
  Set: () => Set2
});
var settings = {
  immutableTypes: false,
  maxErrors: 8,
  maxParseErrors: 1,
  maxInstantiationCount: 128,
  useAcceleration: true,
  exactOptionalPropertyTypes: false,
  enumerableKind: false,
  correctiveParse: false,
  unionPrioritySort: true
};
function Reset() {
  settings.immutableTypes = false;
  settings.maxErrors = 8;
  settings.maxParseErrors = 1;
  settings.maxInstantiationCount = 128;
  settings.useAcceleration = true;
  settings.exactOptionalPropertyTypes = false;
  settings.enumerableKind = false;
  settings.correctiveParse = false;
  settings.unionPrioritySort = true;
}
function Set2(options) {
  for (const key of guard_exports.Keys(options)) {
    const value = options[key];
    if (value !== void 0) {
      Object.defineProperty(settings, key, { value });
    }
  }
}
function Get() {
  return settings;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/keys.mjs
function Keys2(value) {
  return [...guard_exports.Keys(value), ...guard_exports.Symbols(value)];
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/finalize.mjs
function Freeze(value, seen) {
  if (seen.has(value))
    return;
  seen.add(value);
  for (const key of Keys2(value)) {
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    if (!descriptor || !("value" in descriptor))
      continue;
    if (guard_exports.IsObject(descriptor.value))
      Freeze(descriptor.value, seen);
  }
  Object.freeze(value);
}
function Finalize(value) {
  if (!settings_exports.Get().immutableTypes)
    return value;
  Freeze(value, /* @__PURE__ */ new WeakSet());
  return value;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/assign.mjs
function Assign(left, right) {
  Metrics.assign += 1;
  const result2 = {}, rightKeys = Keys2(right), leftKeys = Keys2(left);
  for (const key of leftKeys) {
    if (rightKeys.includes(key))
      continue;
    Object.defineProperty(result2, key, Object.getOwnPropertyDescriptor(left, key));
  }
  for (const key of rightKeys) {
    Object.defineProperty(result2, key, Object.getOwnPropertyDescriptor(right, key));
  }
  return Finalize(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/clone.mjs
function Clone(value) {
  Metrics.clone += 1;
  const result2 = {};
  for (const key of Keys2(value)) {
    if (guard_exports.IsUnsafePropertyKey(key))
      continue;
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    if (guard_exports.IsEqual(descriptor.enumerable, true)) {
      result2[key] = descriptor.value;
    } else {
      Object.defineProperty(result2, key, descriptor);
    }
  }
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/create.mjs
function WithEnumerable(left, right) {
  return { ...left, ...right };
}
function WithHidden(left, right) {
  for (const key of Object.keys(right)) {
    Object.defineProperty(left, key, {
      configurable: true,
      writable: true,
      enumerable: false,
      value: right[key]
    });
  }
  return left;
}
function Create(hidden, enumerable, options = {}) {
  Metrics.create += 1;
  const withEnumerable = WithEnumerable(enumerable, options);
  const withHidden = settings_exports.Get().enumerableKind ? WithEnumerable(withEnumerable, hidden) : WithHidden(withEnumerable, hidden);
  return Finalize(withHidden);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/discard.mjs
function Discard(value, propertyKeys) {
  Metrics.discard += 1;
  const result2 = {};
  for (const key of Keys2(value)) {
    if (propertyKeys.includes(key))
      continue;
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    Object.defineProperty(result2, key, descriptor);
  }
  return Finalize(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/memory/update.mjs
function WithCurrent(current, hiddenKeys, enumerableKeys, result2) {
  for (const key of Keys2(current)) {
    if (guard_exports.IsUnsafePropertyKey(key) || hiddenKeys.includes(key) || enumerableKeys.includes(key))
      continue;
    const descriptor = Object.getOwnPropertyDescriptor(current, key);
    Object.defineProperty(result2, key, descriptor);
  }
}
function WithHidden2(hidden, keys, result2) {
  const enumerableKind = settings_exports.Get().enumerableKind;
  for (const key of keys) {
    if (guard_exports.IsUnsafePropertyKey(key))
      continue;
    Object.defineProperty(result2, key, {
      configurable: true,
      writable: true,
      enumerable: enumerableKind,
      value: hidden[key]
    });
  }
}
function WithEnumerable2(enumerable, keys, result2) {
  for (const key of keys) {
    if (guard_exports.IsUnsafePropertyKey(key))
      continue;
    Object.defineProperty(result2, key, {
      configurable: true,
      enumerable: true,
      writable: true,
      value: enumerable[key]
    });
  }
}
function Update(current, hidden, enumerable) {
  Metrics.update += 1;
  const result2 = {}, hiddenKeys = Keys2(hidden), enumerableKeys = Keys2(enumerable);
  WithCurrent(current, hiddenKeys, enumerableKeys, result2);
  WithHidden2(hidden, hiddenKeys, result2);
  WithEnumerable2(enumerable, enumerableKeys, result2);
  return Finalize(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/schema.mjs
function IsKind(value, kind) {
  return guard_exports.IsObject(value) && guard_exports.HasPropertyKey(value, "~kind") && guard_exports.IsEqual(value["~kind"], kind);
}
function IsSchema(value) {
  return guard_exports.IsObject(value);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/deferred.mjs
function Deferred(action, parameters, options) {
  return memory_exports.Create({ "~kind": "Deferred" }, { type: "deferred", action, parameters, options }, {});
}
function IsDeferred(value) {
  return IsKind(value, "Deferred");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly/instantiate_add.mjs
function AddReadonlyAction(type, options) {
  const result2 = memory_exports.Update(type, { "~readonly": true }, options);
  return result2;
}
function AddReadonlyInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return AddReadonlyAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/optional/instantiate_add.mjs
function AddOptionalAction(type, options) {
  const result2 = memory_exports.Update(type, { "~optional": true }, options);
  return result2;
}
function AddOptionalInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return AddOptionalAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/array.mjs
function _Array_(items, options) {
  return memory_exports.Create({ "~kind": "Array" }, { type: "array", items }, options);
}
function IsArray2(value) {
  return IsKind(value, "Array");
}
function ArrayOptions(type) {
  return memory_exports.Discard(type, ["~kind", "type", "items"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/constructor.mjs
function Constructor(parameters, instanceType, options = {}) {
  return memory_exports.Create({ "~kind": "Constructor" }, { type: "constructor", parameters, instanceType }, options);
}
function IsConstructor2(value) {
  return IsKind(value, "Constructor");
}
function ConstructorOptions(type) {
  return memory_exports.Discard(type, ["~kind", "type", "parameters", "instanceType"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/function.mjs
function _Function_(parameters, returnType, options = {}) {
  return memory_exports.Create({ ["~kind"]: "Function" }, { type: "function", parameters, returnType }, options);
}
function IsFunction2(value) {
  return IsKind(value, "Function");
}
function FunctionOptions(type) {
  return memory_exports.Discard(type, ["~kind", "type", "parameters", "returnType"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/ref.mjs
function Ref(ref, options) {
  return memory_exports.Create({ ["~kind"]: "Ref" }, { $ref: ref }, options);
}
function IsRef(value) {
  return IsKind(value, "Ref");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/generic.mjs
function Generic(parameters, expression) {
  return memory_exports.Create({ "~kind": "Generic" }, { type: "generic", parameters, expression });
}
function IsGeneric(value) {
  return IsKind(value, "Generic");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/any.mjs
function Any(options) {
  return memory_exports.Create({ ["~kind"]: "Any" }, {}, options);
}
function IsAny(value) {
  return IsKind(value, "Any");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/never.mjs
var NeverPattern = "(?!)";
function Never(options) {
  return memory_exports.Create({ "~kind": "Never" }, { not: {} }, options);
}
function IsNever(value) {
  return IsKind(value, "Never");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/_add_optional.mjs
function AddOptionalDeferred(type, options = {}) {
  return Deferred("AddOptional", [type], options);
}
function AddOptional(type, options = {}) {
  return AddOptionalAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/_optional.mjs
function Optional(type) {
  return AddOptional(type);
}
function IsOptional(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "~optional");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/properties.mjs
function RequiredArray(properties) {
  return guard_exports.Keys(properties).filter((key) => !IsOptional(properties[key]));
}
function PropertyKeys(properties) {
  return guard_exports.Keys(properties);
}
function PropertyValues(properties) {
  return guard_exports.Values(properties);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/object.mjs
function _Object_(properties, options = {}) {
  const requiredKeys = RequiredArray(properties);
  const required = requiredKeys.length > 0 ? { required: requiredKeys } : {};
  return memory_exports.Create({ "~kind": "Object" }, { type: "object", ...required, properties }, options);
}
function IsObject2(value) {
  return IsKind(value, "Object");
}
function ObjectOptions(type) {
  return memory_exports.Discard(type, ["~kind", "type", "properties", "required"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/unknown.mjs
function Unknown(options) {
  return memory_exports.Create({ ["~kind"]: "Unknown" }, {}, options);
}
function IsUnknown(value) {
  return IsKind(value, "Unknown");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/cyclic.mjs
function Cyclic($defs, $ref, options) {
  const defs = guard_exports.Keys($defs).reduce((result2, key) => {
    return { ...result2, [key]: memory_exports.Update($defs[key], {}, { $id: key }) };
  }, {});
  return memory_exports.Create({ ["~kind"]: "Cyclic" }, { $defs: defs, $ref }, options);
}
function IsCyclic(value) {
  return IsKind(value, "Cyclic");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/unsafe.mjs
function Unsafe(schema) {
  return memory_exports.Update(schema, { ["~unsafe"]: null }, {});
}
function IsUnsafe(value) {
  return guard_exports.IsObjectNotArray(value) && guard_exports.HasPropertyKey(value, "~unsafe") && guard_exports.IsNull(value["~unsafe"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/arguments/arguments.mjs
var arguments_exports = {};
__export(arguments_exports, {
  Match: () => Match
});
function Match(args, match) {
  return match[args.length]?.(...args) ?? (() => {
    throw Error("Invalid Arguments");
  })();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/infer.mjs
function Infer(...args) {
  const [name, extends_] = arguments_exports.Match(args, {
    2: (name2, extends_2) => [name2, extends_2, extends_2],
    1: (name2) => [name2, Unknown(), Unknown()]
  });
  return memory_exports.Create({ ["~kind"]: "Infer" }, { type: "infer", name, extends: extends_ }, {});
}
function IsInfer(value) {
  return IsKind(value, "Infer");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/dependent.mjs
function Dependent(if_, then_, else_, options = {}) {
  return memory_exports.Create({ "~kind": "Dependent" }, { if: if_, then: then_, else: else_ }, options);
}
function IsDependent(value) {
  return IsKind(value, "Dependent");
}
function DependentOptions(type) {
  return memory_exports.Discard(type, ["~kind", "if", "then", "else"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/enum/typescript_enum_to_enum_values.mjs
function IsTypeScriptEnumLike(value) {
  return guard_exports.IsObjectNotArray(value);
}
function TypeScriptEnumToEnumValues(type) {
  const keys = guard_exports.Keys(type).filter((key) => isNaN(key));
  return keys.reduce((result2, key) => [...result2, type[key]], []);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/enum.mjs
function IsEnumValue(value) {
  return guard_exports.IsString(value) || guard_exports.IsNumber(value);
}
function Enum(value, options) {
  const values = IsTypeScriptEnumLike(value) ? TypeScriptEnumToEnumValues(value) : value;
  return memory_exports.Create({ "~kind": "Enum" }, { enum: values }, options);
}
function IsEnum(value) {
  return IsKind(value, "Enum");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/intersect.mjs
function Intersect(types, options = {}) {
  return memory_exports.Create({ "~kind": "Intersect" }, { allOf: types }, options);
}
function IsIntersect(value) {
  return IsKind(value, "Intersect");
}
function IntersectOptions(type) {
  return memory_exports.Discard(type, ["~kind", "allOf"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/unreachable/unreachable.mjs
function Unreachable() {
  throw new Error("Unreachable");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/system/hashing/hash.mjs
var F64 = new Float64Array(1);
var F64In = new DataView(F64.buffer);
var F64Out = new Uint8Array(F64.buffer);
var encoder = new TextEncoder();

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/_codec.mjs
var EncodeBuilder = class {
  constructor(type, decode) {
    this.type = type;
    this.decode = decode;
  }
  Encode(callback) {
    const type = this.type;
    const decode = IsCodec(type) ? (value) => this.decode(type["~codec"].decode(value)) : this.decode;
    const encode = IsCodec(type) ? (value) => type["~codec"].encode(callback(value)) : callback;
    const codec = { decode, encode };
    return memory_exports.Update(this.type, { "~codec": codec }, {});
  }
};
var DecodeBuilder = class {
  constructor(type) {
    this.type = type;
  }
  Decode(callback) {
    return new EncodeBuilder(this.type, callback);
  }
};
function Codec(type) {
  return new DecodeBuilder(type);
}
function Decode(type, callback) {
  return Codec(type).Decode(callback).Encode(() => {
    throw Error("Encode not implemented");
  });
}
function Encode(type, callback) {
  return Codec(type).Decode(() => {
    throw Error("Decode not implemented");
  }).Encode(callback);
}
function IsCodec(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "~codec") && guard_exports.IsObject(value["~codec"]) && guard_exports.HasPropertyKey(value["~codec"], "encode") && guard_exports.HasPropertyKey(value["~codec"], "decode");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/_immutable.mjs
function Immutable(type) {
  return AddImmutable(type);
}
function IsImmutable(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "~immutable");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/_add_readonly.mjs
function AddReadonlyDeferred(type, options = {}) {
  return Deferred("AddReadonly", [type], options);
}
function AddReadonly(type, options = {}) {
  return AddReadonlyAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/_readonly.mjs
function Readonly(type) {
  return AddReadonly(type);
}
function IsReadonly(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "~readonly");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/_refine.mjs
function RefineAdd(type, refinement) {
  const refinements = IsRefine(type) ? [...type["~refine"], refinement] : [refinement];
  return memory_exports.Update(type, { "~refine": refinements }, {});
}
function Refine(...args) {
  const [type, check, error] = arguments_exports.Match(args, {
    3: (type2, check2, error2) => [type2, check2, error2],
    2: (type2, check2) => [type2, check2, () => "Refine Error"]
  });
  return RefineAdd(type, { check, error });
}
function IsRefinement(value) {
  return guard_exports.IsObjectNotArray(value) && guard_exports.HasPropertyKey(value, "check") && guard_exports.HasPropertyKey(value, "error") && guard_exports.IsFunction(value.check) && guard_exports.IsFunction(value.error);
}
function IsRefine(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "~refine") && guard_exports.IsArray(value["~refine"]) && guard_exports.Every(value["~refine"], 0, (value2) => IsRefinement(value2));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/bigint.mjs
var BigIntPattern = "-?(?:0|[1-9][0-9]*)n";
function BigInt2(options) {
  return memory_exports.Create({ "~kind": "BigInt" }, { type: "bigint" }, options);
}
function IsBigInt2(value) {
  return IsKind(value, "BigInt");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/boolean.mjs
function Boolean2(options) {
  return memory_exports.Create({ "~kind": "Boolean" }, { type: "boolean" }, options);
}
function IsBoolean2(value) {
  return IsKind(value, "Boolean");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/identifier.mjs
function Identifier(name) {
  return memory_exports.Create({ "~kind": "Identifier" }, { name });
}
function IsIdentifier(value) {
  return IsKind(value, "Identifier");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/integer.mjs
var IntegerPattern = "-?(?:0|[1-9][0-9]*)";
function Integer(options) {
  return memory_exports.Create({ "~kind": "Integer" }, { type: "integer" }, options);
}
function IsInteger2(value) {
  return IsKind(value, "Integer");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/literal.mjs
var InvalidLiteralValue = class extends Error {
  constructor(value) {
    super(`Invalid Literal value`);
    Object.defineProperty(this, "cause", {
      value: { value },
      writable: false,
      configurable: false,
      enumerable: false
    });
  }
};
function LiteralTypeName(value) {
  return guard_exports.IsBigInt(value) ? "bigint" : guard_exports.IsBoolean(value) ? "boolean" : guard_exports.IsNumber(value) ? "number" : guard_exports.IsString(value) ? "string" : (() => {
    throw new InvalidLiteralValue(value);
  })();
}
function Literal(value, options) {
  return memory_exports.Create({ "~kind": "Literal" }, { type: LiteralTypeName(value), const: value }, options);
}
function IsLiteralValue(value) {
  return guard_exports.IsBigInt(value) || guard_exports.IsBoolean(value) || guard_exports.IsNumber(value) || guard_exports.IsString(value);
}
function IsLiteralNumber(value) {
  return IsLiteral(value) && guard_exports.IsNumber(value.const);
}
function IsLiteralString(value) {
  return IsLiteral(value) && guard_exports.IsString(value.const);
}
function IsLiteral(value) {
  return IsKind(value, "Literal");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/null.mjs
function Null(options) {
  return memory_exports.Create({ "~kind": "Null" }, { type: "null" }, options);
}
function IsNull2(value) {
  return IsKind(value, "Null");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/number.mjs
var NumberPattern = "-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?";
function Number2(options) {
  return memory_exports.Create({ "~kind": "Number" }, { type: "number" }, options);
}
function IsNumber2(value) {
  return IsKind(value, "Number");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/symbol.mjs
function Symbol2(options) {
  return memory_exports.Create({ "~kind": "Symbol" }, { type: "symbol" }, options);
}
function IsSymbol2(value) {
  return IsKind(value, "Symbol");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/parameter.mjs
function Parameter(...args) {
  const [name, extends_, equals] = arguments_exports.Match(args, {
    3: (name2, extends_2, equals2) => [name2, extends_2, equals2],
    2: (name2, extends_2) => [name2, extends_2, extends_2],
    1: (name2) => [name2, Unknown(), Unknown()]
  });
  return memory_exports.Create({ "~kind": "Parameter" }, { name, extends: extends_, equals }, {});
}
function IsParameter(value) {
  return IsKind(value, "Parameter");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/string.mjs
var StringPattern = ".*";
function String2(options) {
  return memory_exports.Create({ "~kind": "String" }, { type: "string" }, options);
}
function IsString2(value) {
  return IsKind(value, "String");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/union.mjs
function Union(anyOf, options = {}) {
  return memory_exports.Create({ "~kind": "Union" }, { anyOf }, options);
}
function IsUnion(value) {
  return IsKind(value, "Union");
}
function UnionOptions(type) {
  return memory_exports.Discard(type, ["~kind", "anyOf"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/patterns/pattern.mjs
function ParsePatternIntoTypes(pattern) {
  const parsed = Pattern(pattern);
  const result2 = guard_exports.IsEqual(parsed.length, 2) ? parsed[0] : [];
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/template_literal/is_finite.mjs
function FromLiteral(_value) {
  return true;
}
function FromTypesReduce(types) {
  return guard_exports.ShiftLeft(types, (left, right) => FromType(left) ? FromTypesReduce(right) : false, () => true);
}
function FromTypes(types) {
  const result2 = guard_exports.IsEqual(types.length, 0) ? false : FromTypesReduce(types);
  return result2;
}
function FromType(type) {
  return IsUnion(type) ? FromTypes(type.anyOf) : IsLiteral(type) ? FromLiteral(type.const) : false;
}
function IsTemplateLiteralFinite(types) {
  const result2 = FromTypes(types);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/template_literal/create.mjs
function TemplateLiteralCreate(pattern) {
  return memory_exports.Create({ ["~kind"]: "TemplateLiteral" }, { type: "string", pattern }, {});
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/template_literal/decode.mjs
function FromLiteralPush(variants, value, result2 = []) {
  return guard_exports.ShiftLeft(variants, (left, right) => FromLiteralPush(right, value, [...result2, `${left}${value}`]), () => result2);
}
function FromLiteral2(variants, value) {
  return guard_exports.IsEqual(variants.length, 0) ? [`${value}`] : FromLiteralPush(variants, value);
}
function FromUnion(variants, types, result2 = []) {
  return guard_exports.ShiftLeft(types, (left, right) => FromUnion(variants, right, [...result2, ...FromType2(variants, left)]), () => result2);
}
function FromType2(variants, type) {
  const result2 = IsUnion(type) ? FromUnion(variants, type.anyOf) : IsLiteral(type) ? FromLiteral2(variants, type.const) : Unreachable();
  return result2;
}
function DecodeFromSpan(variants, types) {
  return guard_exports.ShiftLeft(types, (left, right) => DecodeFromSpan(FromType2(variants, left), right), () => variants);
}
function VariantsToLiterals(variants) {
  return variants.map((variant) => Literal(variant));
}
function DecodeTypesAsUnion(types) {
  const variants = DecodeFromSpan([], types);
  const literals = VariantsToLiterals(variants);
  const result2 = Union(literals);
  return result2;
}
function DecodeTypes(types) {
  return guard_exports.IsEqual(types.length, 0) ? Unreachable() : (
    // Literal('') :
    guard_exports.IsEqual(types.length, 1) && IsLiteral(types[0]) ? types[0] : DecodeTypesAsUnion(types)
  );
}
function TemplateLiteralDecodeUnsafe(pattern) {
  const types = ParsePatternIntoTypes(pattern);
  const result2 = guard_exports.IsEqual(types.length, 0) ? String2() : IsTemplateLiteralFinite(types) ? DecodeTypes(types) : TemplateLiteralCreate(pattern);
  return result2;
}
function TemplateLiteralDecode(pattern) {
  const decoded = TemplateLiteralDecodeUnsafe(pattern);
  const result2 = IsTemplateLiteral(decoded) ? String2() : decoded;
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/record_create.mjs
function CreateRecord(key, value) {
  const type = "object";
  const patternProperties = { [key]: value };
  return memory_exports.Create({ ["~kind"]: "Record" }, { type, patternProperties });
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_any.mjs
function FromAnyKey(value) {
  return CreateRecord(StringKey, value);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_boolean.mjs
function FromBooleanKey(value) {
  return _Object_({ true: value, false: value });
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/tuple.mjs
function Tuple(types, options = {}) {
  const [items, minItems, additionalItems] = [types, types.length, false];
  return memory_exports.Create({ ["~kind"]: "Tuple" }, { type: "array", additionalItems, items, minItems }, options);
}
function IsTuple(value) {
  return IsKind(value, "Tuple");
}
function TupleOptions(type) {
  return memory_exports.Discard(type, ["~kind", "type", "items", "minItems", "additionalItems"]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/tuple/to_object.mjs
function TupleElementsToProperties(types) {
  const result2 = types.reduceRight((result3, right, index) => {
    return { [index]: right, ...result3 };
  }, {});
  return result2;
}
function TupleToObject(type) {
  const properties = TupleElementsToProperties(type.items);
  const result2 = _Object_(properties);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/optional/instantiate_remove.mjs
function RemoveOptionalOperation(type) {
  return memory_exports.Discard(type, ["~optional"]);
}
function RemoveOptionalAction(type, options) {
  const result2 = memory_exports.Update(RemoveOptionalOperation(type), {}, options);
  return result2;
}
function RemoveOptionalInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return RemoveOptionalAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly/instantiate_remove.mjs
function RemoveReadonlyOperation(type) {
  return memory_exports.Discard(type, ["~readonly"]);
}
function RemoveReadonlyAction(type, options) {
  const result2 = memory_exports.Update(RemoveReadonlyOperation(type), {}, options);
  return result2;
}
function RemoveReadonlyInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return RemoveReadonlyAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/property.mjs
function EvaluatePropertyIntersect(left, right) {
  const isReadonly = IsReadonly(left) && IsReadonly(right);
  const isOptional = IsOptional(left) && IsOptional(right);
  const evaluated = EvaluateIntersect([left, right]);
  const property = RemoveReadonlyAction(RemoveOptionalAction(evaluated, {}), {});
  return isReadonly && isOptional ? AddReadonlyAction(AddOptionalAction(property, {}), {}) : isReadonly ? AddReadonlyAction(property, {}) : isOptional ? AddOptionalAction(property, {}) : property;
}
function EvaluatePropertyUnion(left, right) {
  const isReadonly = IsReadonly(left) || IsReadonly(right);
  const isOptional = IsOptional(left) || IsOptional(right);
  const leftProperty = RemoveReadonlyAction(RemoveOptionalAction(left, {}), {});
  const rightProperty = RemoveReadonlyAction(RemoveOptionalAction(right, {}), {});
  const property = EvaluateUnion([leftProperty, rightProperty]);
  return isReadonly && isOptional ? AddReadonlyAction(AddOptionalAction(property, {}), {}) : isReadonly ? AddReadonlyAction(property, {}) : isOptional ? AddOptionalAction(property, {}) : property;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/composite.mjs
function CompositePropertyKey(left, right, key) {
  return key in left ? key in right ? EvaluatePropertyIntersect(left[key], right[key]) : left[key] : key in right ? right[key] : Never();
}
function CompositeProperties(left, right) {
  const keys = /* @__PURE__ */ new Set([...guard_exports.Keys(left), ...guard_exports.Keys(right)]);
  const result2 = [...keys].reduce((result3, key) => {
    return { ...result3, [key]: CompositePropertyKey(left, right, key) };
  }, {});
  return result2;
}
function GetProperties(type) {
  const result2 = IsObject2(type) ? type.properties : IsTuple(type) ? TupleElementsToProperties(type.items) : {};
  return result2;
}
function Composite(left, right) {
  const leftProperties = GetProperties(left);
  const rightProperties = GetProperties(right);
  const properties = CompositeProperties(leftProperties, rightProperties);
  const result2 = _Object_(properties);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/narrow.mjs
function NarrowCompareRule(left, right) {
  const result2 = Compare(left, right);
  return guard_exports.IsEqual(result2, CompareResultLeftInside) ? left : guard_exports.IsEqual(result2, CompareResultRightInside) ? right : guard_exports.IsEqual(result2, CompareResultEqual) ? right : Never();
}
function CanComposite(type) {
  return IsObject2(type) || IsTuple(type);
}
function NarrowCompositeRule(left, right) {
  const canCompositeLeft = CanComposite(left);
  const canCompositeRight = CanComposite(right);
  return canCompositeLeft && canCompositeRight ? Composite(left, right) : canCompositeLeft && !canCompositeRight ? left : !canCompositeLeft && canCompositeRight ? right : NarrowCompareRule(left, right);
}
function Narrow(left, right) {
  return IsNever(left) ? left : IsAny(left) ? left : IsUnknown(left) ? right : IsNever(right) ? right : IsAny(right) ? right : IsUnknown(right) ? left : NarrowCompositeRule(left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/distribute.mjs
function ShouldEvaluate(left, right) {
  const result2 = IsUnion(left) || IsUnion(right);
  return result2;
}
function DistributeOperation(left, right) {
  const evaluatedLeft = EvaluateType(left);
  const evaluatedRight = EvaluateType(right);
  const shouldEvaluate = ShouldEvaluate(evaluatedLeft, evaluatedRight);
  const result2 = shouldEvaluate ? EvaluateIntersect([evaluatedLeft, evaluatedRight]) : Narrow(evaluatedLeft, evaluatedRight);
  return result2;
}
function DistributeType(type, types, result2 = []) {
  return guard_exports.ShiftLeft(types, (left, right) => DistributeType(type, right, [...result2, DistributeOperation(left, type)]), () => guard_exports.IsEqual(result2.length, 0) ? [type] : result2);
}
function DistributeUnion(types, distribution, result2 = []) {
  return guard_exports.ShiftLeft(types, (left, right) => DistributeUnion(right, distribution, [...result2, ...Distribute([left], distribution)]), () => result2);
}
function Distribute(types, result2 = []) {
  return guard_exports.ShiftLeft(types, (left, right) => IsUnion(left) ? Distribute(right, DistributeUnion(left.anyOf, result2)) : Distribute(right, DistributeType(left, result2)), () => result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/exclude/operation.mjs
function ExcludeType(left, right) {
  const check = Extends({}, left, right);
  const result2 = result_exports.IsExtendsTrueLike(check) ? [] : [left];
  return result2;
}
function ExcludeUnion(left, right, result2 = []) {
  return guard_exports.ShiftLeft(left, (head, tail) => ExcludeUnion(tail, right, [...result2, ...ExcludeType(head, right)]), () => result2);
}
function ExcludeOperation(left, right) {
  const evaluated = EvaluateType(left);
  const canonical = IsUnion(evaluated) ? evaluated.anyOf : [evaluated];
  const remaining = ExcludeUnion(canonical, right);
  const result2 = EvaluateUnion(remaining);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/evaluate.mjs
function EvaluateDependent(if_, then_, else_) {
  const intersected = EvaluateIntersect([if_, then_]);
  const excluded = ExcludeOperation(else_, if_);
  const result2 = EvaluateUnion([intersected, excluded]);
  return result2;
}
function EvaluateEnum(values, result2 = []) {
  return guard_exports.ShiftLeft(values, (left, right) => EvaluateEnum(right, [...result2, Literal(left)]), () => EvaluateUnion(result2));
}
function EvaluateIntersect(types) {
  const distribution = Distribute(types);
  const broadend = Broaden(distribution);
  const result2 = EvaluateUnion(broadend);
  return result2;
}
function EvaluateTemplateLiteral(pattern) {
  const evaluated = TemplateLiteralDecode(pattern);
  const result2 = EvaluateType(evaluated);
  return result2;
}
function EvaluateUnion(types) {
  const broadend = Broaden(types);
  const result2 = EvaluateUnionFast(broadend);
  return result2;
}
function EvaluateType(type) {
  const result2 = IsDependent(type) ? EvaluateDependent(type.if, type.then, type.else) : IsEnum(type) ? EvaluateEnum(type.enum) : IsIntersect(type) ? EvaluateIntersect(type.allOf) : IsTemplateLiteral(type) ? EvaluateTemplateLiteral(type.pattern) : IsUnion(type) ? EvaluateUnion(type.anyOf) : type;
  return result2;
}
function EvaluateUnionFast(types) {
  const result2 = guard_exports.IsEqual(types.length, 1) ? types[0] : guard_exports.IsEqual(types.length, 0) ? Never() : Union(types);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_enum.mjs
function FromEnumKey(values, value) {
  const unionKey = EvaluateEnum(values);
  const result2 = FromKey(unionKey, value);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_integer.mjs
function FromIntegerKey(_key, value) {
  const result2 = CreateRecord(IntegerKey, value);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_intersect.mjs
function FromIntersectKey(types, value) {
  const evaluatedKey = EvaluateIntersect(types);
  const result2 = FromKey(evaluatedKey, value);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_literal.mjs
function FromLiteralKey(key, value) {
  return guard_exports.IsString(key) || guard_exports.IsNumber(key) ? _Object_({ [key]: value }) : guard_exports.IsEqual(key, false) ? _Object_({ false: value }) : guard_exports.IsEqual(key, true) ? _Object_({ true: value }) : _Object_({});
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_number.mjs
function FromNumberKey(_key, value) {
  const result2 = CreateRecord(NumberKey, value);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_string.mjs
function FromStringKey(key, value) {
  return guard_exports.HasPropertyKey(key, "pattern") && (guard_exports.IsString(key.pattern) || key.pattern instanceof RegExp) ? CreateRecord(key.pattern.toString(), value) : CreateRecord(StringKey, value);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_template_literal.mjs
function FromTemplateKey(pattern, value) {
  const types = ParsePatternIntoTypes(pattern);
  const finite = IsTemplateLiteralFinite(types);
  const result2 = finite ? FromKey(EvaluateTemplateLiteral(pattern), value) : CreateRecord(pattern, value);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/flatten.mjs
function FlattenType(type) {
  const result2 = IsUnion(type) ? Flatten(type.anyOf) : [type];
  return result2;
}
function Flatten(types, result2 = []) {
  return guard_exports.ShiftLeft(types, (left, right) => Flatten(right, [...result2, ...FlattenType(left)]), () => result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key_union.mjs
function StringOrNumberCheck(types) {
  return types.some((type) => IsString2(type) || IsNumber2(type) || IsInteger2(type));
}
function TryBuildRecord(types, value) {
  return guard_exports.IsEqual(StringOrNumberCheck(types), true) ? CreateRecord(StringKey, value) : void 0;
}
function CreateProperties(types, value) {
  return types.reduce((result2, left) => {
    return IsLiteral(left) && (guard_exports.IsString(left.const) || guard_exports.IsNumber(left.const)) ? { ...result2, [left.const]: value } : result2;
  }, {});
}
function CreateObject(types, value) {
  const properties = CreateProperties(types, value);
  const result2 = _Object_(properties);
  return result2;
}
function FromUnionKey(types, value) {
  const flattened = Flatten(types);
  const record = TryBuildRecord(flattened, value);
  return IsSchema(record) ? record : CreateObject(flattened, value);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/from_key.mjs
function FromKey(key, value) {
  const result2 = IsAny(key) ? FromAnyKey(value) : IsBoolean2(key) ? FromBooleanKey(value) : IsEnum(key) ? FromEnumKey(key.enum, value) : IsInteger2(key) ? FromIntegerKey(key, value) : IsIntersect(key) ? FromIntersectKey(key.allOf, value) : IsLiteral(key) ? FromLiteralKey(key.const, value) : IsNumber2(key) ? FromNumberKey(key, value) : IsUnion(key) ? FromUnionKey(key.anyOf, value) : IsString2(key) ? FromStringKey(key, value) : IsTemplateLiteral(key) ? FromTemplateKey(key.pattern, value) : _Object_({});
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/record/instantiate.mjs
function RecordAction(key, value, options) {
  const result2 = CanInstantiate([key]) ? memory_exports.Update(FromKey(key, value), {}, options) : RecordDeferred(key, value, options);
  return result2;
}
function RecordInstantiate(context, state, key, value, options) {
  const instantiatedKey = InstantiateType(context, state, key);
  const instantiatedValue = InstantiateType(context, state, value);
  return RecordAction(instantiatedKey, instantiatedValue, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/record.mjs
var IntegerKey = `^${IntegerPattern}$`;
var NumberKey = `^${NumberPattern}$`;
var StringKey = `^${StringPattern}$`;
function RecordDeferred(key, value, options = {}) {
  return Deferred("Record", [key, value], options);
}
function Record(key, value, options = {}) {
  return RecordAction(key, value, options);
}
function RecordFromPattern(pattern, value) {
  return CreateRecord(pattern, value);
}
function RecordPatternToType(pattern) {
  const result2 = guard_exports.IsEqual(pattern, StringKey) ? String2() : guard_exports.IsEqual(pattern, IntegerKey) ? Integer() : guard_exports.IsEqual(pattern, NumberKey) ? Number2() : TemplateLiteralDecodeUnsafe(pattern);
  return result2;
}
function RecordPattern(type) {
  return guard_exports.Keys(type.patternProperties)[0];
}
function RecordKey(type) {
  const pattern = RecordPattern(type);
  const result2 = RecordPatternToType(pattern);
  return result2;
}
function RecordValue(type) {
  return type.patternProperties[RecordPattern(type)];
}
function IsRecord(value) {
  return IsKind(value, "Record");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/rest.mjs
function Rest(type) {
  return memory_exports.Create({ "~kind": "Rest" }, { type: "rest", items: type }, {});
}
function IsRest(value) {
  return IsKind(value, "Rest");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/this.mjs
function This(options) {
  return memory_exports.Create({ ["~kind"]: "This" }, { $ref: "#" }, options);
}
function IsThis(value) {
  return IsKind(value, "This");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/undefined.mjs
function Undefined(options) {
  return memory_exports.Create({ "~kind": "Undefined" }, { type: "undefined" }, options);
}
function IsUndefined2(value) {
  return IsKind(value, "Undefined");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/void.mjs
function Void(options) {
  return memory_exports.Create({ "~kind": "Void" }, { type: "void" }, options);
}
function IsVoid(value) {
  return IsKind(value, "Void");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/mapping.mjs
function IntrinsicOrCall(ref, parameters) {
  return guard_exports.IsEqual(ref, "Array") ? _Array_(parameters[0]) : guard_exports.IsEqual(ref, "Capitalize") ? CapitalizeDeferred(parameters[0]) : guard_exports.IsEqual(ref, "ConstructorParameters") ? ConstructorParametersDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Evaluate") ? EvaluateDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Exclude") ? ExcludeDeferred(parameters[0], parameters[1]) : guard_exports.IsEqual(ref, "Extract") ? ExtractDeferred(parameters[0], parameters[1]) : guard_exports.IsEqual(ref, "Index") ? IndexDeferred(parameters[0], parameters[1]) : guard_exports.IsEqual(ref, "InstanceType") ? InstanceTypeDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Lowercase") ? LowercaseDeferred(parameters[0]) : guard_exports.IsEqual(ref, "NonNullable") ? NonNullableDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Omit") ? OmitDeferred(parameters[0], parameters[1]) : guard_exports.IsEqual(ref, "Parameters") ? ParametersDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Partial") ? PartialDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Pick") ? PickDeferred(parameters[0], parameters[1]) : guard_exports.IsEqual(ref, "Readonly") ? ReadonlyObjectDeferred(parameters[0]) : guard_exports.IsEqual(ref, "KeyOf") ? KeyOfDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Record") ? RecordDeferred(parameters[0], parameters[1]) : guard_exports.IsEqual(ref, "Required") ? RequiredDeferred(parameters[0]) : guard_exports.IsEqual(ref, "ReturnType") ? ReturnTypeDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Uncapitalize") ? UncapitalizeDeferred(parameters[0]) : guard_exports.IsEqual(ref, "Uppercase") ? UppercaseDeferred(parameters[0]) : CallConstruct(Ref(ref), parameters);
}
function Unreachable2() {
  throw Error("Unreachable");
}
function DelimitedDecode(input, result2 = []) {
  return guard_exports.ShiftLeft(input, (left, right) => DelimitedDecode(right, [...result2, left[1]]), () => result2);
}
function Delimited(input) {
  return guard_exports.IsEqual(input.length, 3) ? [input[0], ...DelimitedDecode(input[1])] : [];
}
function GenericParameterExtendsEqualsMapping(input) {
  return Parameter(input[0], input[2], input[4]);
}
function GenericParameterExtendsMapping(input) {
  return Parameter(input[0], input[2], input[2]);
}
function GenericParameterEqualsMapping(input) {
  return Parameter(input[0], Unknown(), input[2]);
}
function GenericParameterIdentifierMapping(input) {
  return Parameter(input, Unknown(), Unknown());
}
function GenericParameterMapping(input) {
  return input;
}
function GenericParameterListMapping(input) {
  return Delimited(input);
}
function GenericParametersMapping(input) {
  return input[1];
}
function GenericCallArgumentListMapping(input) {
  return Delimited(input);
}
function GenericCallArgumentsMapping(input) {
  return input[1];
}
function GenericCallMapping(input) {
  return IntrinsicOrCall(input[0], input[1]);
}
function OptionalSemiColonMapping(input) {
  return null;
}
function KeywordStringMapping(input) {
  return String2();
}
function KeywordNumberMapping(input) {
  return Number2();
}
function KeywordBooleanMapping(input) {
  return Boolean2();
}
function KeywordUndefinedMapping(input) {
  return Undefined();
}
function KeywordNullMapping(input) {
  return Null();
}
function KeywordIntegerMapping(input) {
  return Integer();
}
function KeywordBigIntMapping(input) {
  return BigInt2();
}
function KeywordUnknownMapping(input) {
  return Unknown();
}
function KeywordAnyMapping(input) {
  return Any();
}
function KeywordObjectMapping(input) {
  return _Object_({});
}
function KeywordNeverMapping(input) {
  return Never();
}
function KeywordSymbolMapping(input) {
  return Symbol2();
}
function KeywordVoidMapping(input) {
  return Void();
}
function KeywordThisMapping(input) {
  return This();
}
function LiteralBigIntMapping(input) {
  return Literal(BigInt(input));
}
function LiteralBooleanMapping(input) {
  return Literal(guard_exports.IsEqual(input, "true"));
}
function LiteralNumberMapping(input) {
  return Literal(parseFloat(input));
}
function LiteralStringMapping(input) {
  return Literal(input);
}
function TemplateInterpolateMapping(input) {
  return input[1];
}
function TemplateSpanMapping(input) {
  return Literal(input);
}
function TemplateBodyMapping(input) {
  return guard_exports.IsEqual(input.length, 3) ? [input[0], input[1], ...input[2]] : [input[0]];
}
function TemplateLiteralTypesMapping(input) {
  return input[1];
}
function TemplateLiteralMapping(input) {
  return TemplateLiteralDeferred(input);
}
function DependentMapping(input) {
  return guard_exports.IsEqual(input.length, 6) ? Dependent(input[1], input[3], input[5]) : Dependent(input[1], input[3], Unknown());
}
function KeyOfMapping(input) {
  return input.length > 0;
}
function IndexArrayMapping(input) {
  return input.reduce((result2, current) => {
    return guard_exports.IsEqual(current.length, 3) ? [...result2, [current[1]]] : [...result2, []];
  }, []);
}
function ExtendsMapping(input) {
  return guard_exports.IsEqual(input.length, 6) ? [input[1], input[3], input[5]] : [];
}
function BaseMapping(input) {
  return guard_exports.IsArray(input) && guard_exports.IsEqual(input.length, 3) ? input[1] : input;
}
function WithMapping(input) {
  return guard_exports.IsEqual(input.length, 2) ? input[1] : [];
}
function FactorIndexArray(Type2, indexArray) {
  return indexArray.reduce((result2, left) => {
    const _left = left;
    return guard_exports.IsEqual(_left.length, 1) ? IndexDeferred(result2, _left[0]) : guard_exports.IsEqual(_left.length, 0) ? _Array_(result2) : Unreachable2();
  }, Type2);
}
function FactorExtends(type, extend) {
  return guard_exports.IsEqual(extend.length, 3) ? ConditionalDeferred(type, extend[0], extend[1], extend[2]) : type;
}
function FactorWith(type, withClause) {
  return guard_exports.IsArray(withClause) && guard_exports.IsEqual(withClause.length, 0) ? type : WithDeferred(type, withClause);
}
function FactorMapping(input) {
  const [keyOf, type, indexArray, extend, withClause] = input;
  return FactorWith(keyOf ? FactorExtends(KeyOfDeferred(FactorIndexArray(type, indexArray)), extend) : FactorExtends(FactorIndexArray(type, indexArray), extend), withClause);
}
function ExprBinaryMapping(left, rest) {
  return guard_exports.IsEqual(rest.length, 3) ? (() => {
    const [operator, right, next] = rest;
    const Schema = ExprBinaryMapping(right, next);
    if (guard_exports.IsEqual(operator, "&")) {
      return IsIntersect(Schema) ? Intersect([left, ...Schema.allOf]) : Intersect([left, Schema]);
    }
    if (guard_exports.IsEqual(operator, "|")) {
      return IsUnion(Schema) ? Union([left, ...Schema.anyOf]) : Union([left, Schema]);
    }
    Unreachable2();
  })() : left;
}
function ExprTermTailMapping(input) {
  return input;
}
function ExprTermMapping(input) {
  const [left, rest] = input;
  return ExprBinaryMapping(left, rest);
}
function ExprTailMapping(input) {
  return input;
}
function ExprMapping(input) {
  const [left, rest] = input;
  return ExprBinaryMapping(left, rest);
}
function ExprReadonlyMapping(input) {
  return AddImmutableDeferred(input[1]);
}
function ExprPipeMapping(input) {
  return input[1];
}
function GenericTypeMapping(input) {
  return Generic(input[0], input[2]);
}
function InferTypeMapping(input) {
  return guard_exports.IsEqual(input.length, 4) ? Infer(input[1], input[3]) : guard_exports.IsEqual(input.length, 2) ? Infer(input[1], Unknown()) : Unreachable2();
}
function TypeMapping(input) {
  return input;
}
function PropertyKeyNumberMapping(input) {
  return `${input}`;
}
function PropertyKeyIdentMapping(input) {
  return input;
}
function PropertyKeyQuotedMapping(input) {
  return input;
}
function PropertyKeyIndexMapping(input) {
  return IsInteger2(input[3]) ? IntegerKey : IsNumber2(input[3]) ? NumberKey : IsSymbol2(input[3]) ? StringKey : IsString2(input[3]) ? StringKey : Unreachable2();
}
function PropertyKeyMapping(input) {
  return input;
}
function ReadonlyMapping(input) {
  return input.length > 0;
}
function OptionalMapping(input) {
  return input.length > 0;
}
function PropertyMapping(input) {
  const [isReadonly, key, isOptional, _colon, type] = input;
  return {
    [key]: isReadonly && isOptional ? AddReadonlyDeferred(AddOptionalDeferred(type)) : isReadonly && !isOptional ? AddReadonlyDeferred(type) : !isReadonly && isOptional ? AddOptionalDeferred(type) : type
  };
}
function PropertyDelimiterMapping(input) {
  return input;
}
function PropertyListMapping(input) {
  return Delimited(input);
}
function PropertiesReduce(propertyList) {
  return propertyList.reduce((result2, left) => {
    const isPatternProperties = guard_exports.HasPropertyKey(left, IntegerKey) || guard_exports.HasPropertyKey(left, NumberKey) || guard_exports.HasPropertyKey(left, StringKey);
    return isPatternProperties ? [result2[0], memory_exports.Assign(result2[1], left)] : [memory_exports.Assign(result2[0], left), result2[1]];
  }, [{}, {}]);
}
function PropertiesMapping(input) {
  return PropertiesReduce(input[1]);
}
function _Object_Mapping(input) {
  const [properties, patternProperties] = input;
  const options = guard_exports.IsEqual(guard_exports.Keys(patternProperties).length, 0) ? {} : { patternProperties };
  return _Object_(properties, options);
}
function ElementNamedMapping(input) {
  return guard_exports.IsEqual(input.length, 5) ? AddReadonlyDeferred(AddOptionalDeferred(input[4])) : guard_exports.IsEqual(input.length, 3) ? input[2] : guard_exports.IsEqual(input.length, 4) ? guard_exports.IsEqual(input[2], "readonly") ? AddReadonlyDeferred(input[3]) : AddOptionalDeferred(input[3]) : Unreachable2();
}
function ElementBaseMapping(input) {
  if (!guard_exports.IsArray(input) || !guard_exports.IsEqual(input.length, 3))
    return input;
  const [isReadonly, type, isOptional] = input;
  return isReadonly && isOptional ? AddReadonlyDeferred(AddOptionalDeferred(type)) : isReadonly && !isOptional ? AddReadonlyDeferred(type) : !isReadonly && isOptional ? AddOptionalDeferred(type) : type;
}
function ElementMapping(input) {
  return guard_exports.IsEqual(input.length, 2) ? Rest(input[1]) : guard_exports.IsEqual(input.length, 1) ? input[0] : Unreachable2();
}
function ElementListMapping(input) {
  return Delimited(input);
}
function _Tuple_Mapping(input) {
  return Tuple(input[1]);
}
function ParameterReadonlyOptionalMapping(input) {
  return AddReadonlyDeferred(AddOptionalDeferred(input[4]));
}
function ParameterReadonlyMapping(input) {
  return AddReadonlyDeferred(input[3]);
}
function ParameterOptionalMapping(input) {
  return AddOptionalDeferred(input[3]);
}
function ParameterTypeMapping(input) {
  return input[2];
}
function ParameterBaseMapping(input) {
  return input;
}
function ParameterMapping(input) {
  return guard_exports.IsEqual(input.length, 2) ? Rest(input[1]) : guard_exports.IsEqual(input.length, 1) ? input[0] : Unreachable2();
}
function ParameterListMapping(input) {
  return Delimited(input);
}
function _Function_Mapping(input) {
  return _Function_(input[1], input[4]);
}
function _Constructor_Mapping(input) {
  return Constructor(input[2], input[5]);
}
function ApplyReadonly(state, type) {
  return guard_exports.IsEqual(state, "remove") ? RemoveReadonlyDeferred(type) : guard_exports.IsEqual(state, "add") ? AddReadonlyDeferred(type) : type;
}
function MappedReadonlyMapping(input) {
  return guard_exports.IsEqual(input.length, 2) && guard_exports.IsEqual(input[0], "-") ? "remove" : guard_exports.IsEqual(input.length, 2) && guard_exports.IsEqual(input[0], "+") ? "add" : guard_exports.IsEqual(input.length, 1) ? "add" : "none";
}
function ApplyOptional(state, type) {
  return guard_exports.IsEqual(state, "remove") ? RemoveOptionalDeferred(type) : guard_exports.IsEqual(state, "add") ? AddOptionalDeferred(type) : type;
}
function MappedOptionalMapping(input) {
  return guard_exports.IsEqual(input.length, 2) && guard_exports.IsEqual(input[0], "-") ? "remove" : guard_exports.IsEqual(input.length, 2) && guard_exports.IsEqual(input[0], "+") ? "add" : guard_exports.IsEqual(input.length, 1) ? "add" : "none";
}
function MappedAsMapping(input) {
  return guard_exports.IsEqual(input.length, 2) ? [input[1]] : [];
}
function _Mapped_Mapping(input) {
  return guard_exports.IsArray(input[6]) && guard_exports.IsEqual(input[6].length, 1) ? MappedDeferred(Identifier(input[3]), input[5], input[6][0], ApplyReadonly(input[1], ApplyOptional(input[8], input[10]))) : MappedDeferred(Identifier(input[3]), input[5], Ref(input[3]), ApplyReadonly(input[1], ApplyOptional(input[8], input[10])));
}
function ReferenceMapping(input) {
  return Ref(input);
}
function WithBigIntMapping(input) {
  return BigInt(input);
}
function WithNumberMapping(input) {
  return parseFloat(input);
}
function WithBooleanMapping(input) {
  return guard_exports.IsEqual(input, "true");
}
function WithStringMapping(input) {
  return input;
}
function WithNullMapping(input) {
  return null;
}
function WithUndefinedMapping(input) {
  return void 0;
}
function WithPropertyMapping(input) {
  return { [input[0]]: input[2] };
}
function WithPropertyListMapping(input) {
  return Delimited(input);
}
function WithObjectMappingReduce(propertyList) {
  return propertyList.reduce((result2, left) => {
    return memory_exports.Assign(result2, left);
  }, {});
}
function WithObjectMapping(input) {
  return WithObjectMappingReduce(input[1]);
}
function WithElementListMapping(input) {
  return Delimited(input);
}
function WithArrayMapping(input) {
  return input[1];
}
function WithValueMapping(input) {
  return input;
}
function PatternBigIntMapping(input) {
  return BigInt2();
}
function PatternStringMapping(input) {
  return String2();
}
function PatternNumberMapping(input) {
  return Number2();
}
function PatternIntegerMapping(input) {
  return Integer();
}
function PatternNeverMapping(input) {
  return Never();
}
function PatternTextMapping(input) {
  return Literal(input);
}
function PatternBaseMapping(input) {
  return input;
}
function PatternGroupMapping(input) {
  return Union(input[1]);
}
function PatternUnionMapping(input) {
  return input.length === 3 ? [...input[0], ...input[2]] : input.length === 1 ? [...input[0]] : [];
}
function PatternTermMapping(input) {
  return [input[0], ...input[1]];
}
function PatternBodyMapping(input) {
  return input;
}
function PatternMapping(input) {
  return input[1];
}
function InterfaceDeclarationHeritageListMapping(input) {
  return Delimited(input);
}
function InterfaceDeclarationHeritageMapping(input) {
  return guard_exports.IsEqual(input.length, 2) ? input[1] : [];
}
function InterfaceDeclarationGenericMapping(input) {
  const parameters = input[2];
  const heritage = input[3];
  const [properties, patternProperties] = input[4];
  const options = guard_exports.IsEqual(guard_exports.Keys(patternProperties).length, 0) ? {} : { patternProperties };
  return { [input[1]]: Generic(parameters, InterfaceDeferred(heritage, properties, options)) };
}
function InterfaceDeclarationMapping(input) {
  const heritage = input[2];
  const [properties, patternProperties] = input[3];
  const options = guard_exports.IsEqual(guard_exports.Keys(patternProperties).length, 0) ? {} : { patternProperties };
  return { [input[1]]: InterfaceDeferred(heritage, properties, options) };
}
function TypeAliasDeclarationGenericMapping(input) {
  return { [input[1]]: Generic(input[2], input[4]) };
}
function TypeAliasDeclarationMapping(input) {
  return { [input[1]]: input[3] };
}
function ExportKeywordMapping(input) {
  return null;
}
function ModuleDeclarationDelimiterMapping(input) {
  return input;
}
function ModuleDeclarationListMapping(input) {
  return Delimited(input);
}
function ModuleDeclarationMapping(input) {
  return input[1];
}
function ModuleMapping(input) {
  const [moduleDeclaration, moduleDeclarationList] = [input[0], input[1]];
  return ModuleDeferred(memory_exports.Assign(moduleDeclaration, PropertiesReduce(moduleDeclarationList)[0]));
}
function ScriptMapping(input) {
  return input;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/internal/match.mjs
function IsMatch(value) {
  return IsEqual(value.length, 2);
}
function Match2(input, ok, fail) {
  return IsMatch(input) ? ok(input[0], input[1]) : fail();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/internal/take.mjs
function TakeVariant(variant, input) {
  return IsEqual(input.indexOf(variant), 0) ? [variant, input.slice(variant.length)] : [];
}
function Take(variants, input) {
  for (let i = 0; i < variants.length; i++) {
    const result2 = TakeVariant(variants[i], input);
    if (IsMatch(result2))
      return result2;
  }
  return [];
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/internal/char.mjs
function Range(start, end) {
  return Array.from({ length: end - start + 1 }, (_, i) => String.fromCharCode(start + i));
}
var Alpha = [
  ...Range(97, 122),
  // Lowercase
  ...Range(65, 90)
  // Uppercase
];
var Zero = "0";
var NonZero = Range(49, 57);
var Digit = [Zero, ...NonZero];
var WhiteSpace = " ";
var NewLine = "\n";
var UnderScore = "_";
var Dot = ".";
var DollarSign = "$";
var Hyphen = "-";

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/internal/trim.mjs
var LineComment = "//";
var OpenComment = "/*";
var CloseComment = "*/";
function DiscardMultilineComment(input) {
  const index = input.indexOf(CloseComment);
  const result2 = IsEqual(index, -1) ? "" : input.slice(index + 2);
  return result2;
}
function DiscardLineComment(input) {
  const index = input.indexOf(NewLine);
  const result2 = IsEqual(index, -1) ? "" : input.slice(index);
  return result2;
}
function TrimStartUntilNewline(input) {
  return input.replace(/^[ \t\r\f\v]+/, "");
}
function TrimWhitespace(input) {
  const trimmed = TrimStartUntilNewline(input);
  return trimmed.startsWith(OpenComment) ? TrimWhitespace(DiscardMultilineComment(trimmed.slice(2))) : trimmed.startsWith(LineComment) ? TrimWhitespace(DiscardLineComment(trimmed.slice(2))) : trimmed;
}
function Trim(input) {
  const trimmed = input.trimStart();
  return trimmed.startsWith(OpenComment) ? Trim(DiscardMultilineComment(trimmed.slice(2))) : trimmed.startsWith(LineComment) ? Trim(DiscardLineComment(trimmed.slice(2))) : trimmed;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/internal/optional.mjs
function Optional2(value, input) {
  return Match2(Take([value], input), (Optional4, Rest2) => [Optional4, Rest2], () => ["", input]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/internal/many.mjs
function IsDiscard(discard, input) {
  return discard.includes(input);
}
function Many(allowed, discard, input, result2 = "") {
  return Match2(Take(allowed, input), (Char, Rest2) => IsDiscard(discard, Char) ? Many(allowed, discard, Rest2, result2) : Many(allowed, discard, Rest2, `${result2}${Char}`), () => [result2, input]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/unsigned_integer.mjs
function TakeNonZero(input) {
  return Take(NonZero, input);
}
var AllowedDigits = [...Digit, UnderScore];
function TakeDigits(input) {
  return Many(AllowedDigits, [UnderScore], input);
}
function TakeUnsignedInteger(input) {
  return Match2(Take([Zero], input), (Zero2, ZeroRest) => [Zero2, ZeroRest], () => Match2(
    TakeNonZero(input),
    (NonZero2, NonZeroRest) => Match2(TakeDigits(NonZeroRest), (Digits, DigitsRest) => [`${NonZero2}${Digits}`, DigitsRest], () => []),
    // fail: did not match Digits
    () => []
  ));
}
function UnsignedInteger(input) {
  return TakeUnsignedInteger(Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/integer.mjs
function TakeSign(input) {
  return Optional2(Hyphen, input);
}
function TakeSignedInteger(input) {
  return Match2(
    TakeSign(input),
    (Sign, SignRest) => Match2(UnsignedInteger(SignRest), (UnsignedInteger2, UnsignedIntegerRest) => [`${Sign}${UnsignedInteger2}`, UnsignedIntegerRest], () => []),
    // fail: did not match unsigned integer
    () => []
  );
}
function Integer2(input) {
  return TakeSignedInteger(Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/bigint.mjs
function TakeBigInt(input) {
  return Match2(
    Integer2(input),
    (Integer3, IntegerRest) => Match2(Take(["n"], IntegerRest), (_N, NRest) => [`${Integer3}`, NRest], () => []),
    // fail: did not match 'n'
    () => []
  );
}
function BigInt3(input) {
  return TakeBigInt(input);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/const.mjs
function TakeConst(const_, input) {
  return Take([const_], input);
}
function Const(const_, input) {
  return IsEqual(const_, "") ? ["", input] : const_.startsWith(NewLine) ? TakeConst(const_, TrimWhitespace(input)) : const_.startsWith(WhiteSpace) ? TakeConst(const_, input) : TakeConst(const_, Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/ident.mjs
var Initial = [...Alpha, UnderScore, DollarSign];
function TakeInitial(input) {
  return Take(Initial, input);
}
var Remaining = [...Initial, ...Digit];
function TakeRemaining(input, result2 = "") {
  return Match2(Take(Remaining, input), (Remaining2, RemainingRest) => TakeRemaining(RemainingRest, `${result2}${Remaining2}`), () => [result2, input]);
}
function TakeIdent(input) {
  return Match2(
    TakeInitial(input),
    (Initial2, InitialRest) => Match2(TakeRemaining(InitialRest), (Remaining2, RemainingRest) => [`${Initial2}${Remaining2}`, RemainingRest], () => []),
    // fail: did not match Remaining
    () => []
  );
}
function Ident(input) {
  return TakeIdent(Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/unsigned_number.mjs
var AllowedDigits2 = [...Digit, UnderScore];
function IsLeadingDot(input) {
  return IsMatch(Take([Dot], input));
}
function TakeFractional(input) {
  return Match2(Many(AllowedDigits2, [UnderScore], input), (Digits, DigitsRest) => IsEqual(Digits, "") ? [] : [Digits, DigitsRest], () => []);
}
function LeadingDot(input) {
  return Match2(
    Take([Dot], input),
    (Dot2, DotRest) => Match2(TakeFractional(DotRest), (Fractional, FractionalRest) => [`0${Dot2}${Fractional}`, FractionalRest], () => []),
    // fail: did not match Fractional
    () => []
  );
}
function LeadingInteger(input) {
  return Match2(
    UnsignedInteger(input),
    (Integer3, IntegerRest) => Match2(
      Take([Dot], IntegerRest),
      (Dot2, DotRest) => Match2(TakeFractional(DotRest), (Fractional, FractionalRest) => [`${Integer3}${Dot2}${Fractional}`, FractionalRest], () => [`${Integer3}`, DotRest]),
      // fail: did not match Fractional, use Integer
      () => [`${Integer3}`, IntegerRest]
    ),
    // fail: did not match Dot, use Integer
    () => []
  );
}
function TakeUnsignedNumber(input) {
  return IsLeadingDot(input) ? LeadingDot(input) : LeadingInteger(input);
}
function UnsignedNumber(input) {
  return TakeUnsignedNumber(Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/number.mjs
function TakeSign2(input) {
  return Optional2(Hyphen, input);
}
function TakeSignedNumber(input) {
  return Match2(
    TakeSign2(input),
    (Sign, SignRest) => Match2(UnsignedNumber(SignRest), (UnsignedInteger2, UnsignedIntegerRest) => [`${Sign}${UnsignedInteger2}`, UnsignedIntegerRest], () => []),
    // fail: did not match unsigned integer
    () => []
  );
}
function Number3(input) {
  return TakeSignedNumber(Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/until.mjs
function TakeOne(input) {
  const result2 = IsEqual(input, "") ? [] : [input.slice(0, 1), input.slice(1)];
  return result2;
}
function IsInputMatchSentinal(end, input) {
  return ShiftLeft(end, (left, right) => input.startsWith(left) ? true : IsInputMatchSentinal(right, input), () => false);
}
function Until(end, input, result2 = "") {
  return Match2(
    TakeOne(input),
    (One, Rest2) => IsInputMatchSentinal(end, input) ? [result2, input] : Until(end, Rest2, `${result2}${One}`),
    () => []
  );
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/span.mjs
function MultiLine(start, end, input) {
  return Match2(
    Take([start], input),
    (_, Rest2) => Match2(
      Until([end], Rest2),
      (Until2, UntilRest) => Match2(Take([end], UntilRest), (_2, Rest3) => [`${Until2}`, Rest3], () => []),
      // fail: did not match End
      () => []
    ),
    // fail: did not match Until
    () => []
  );
}
function SingleLine(start, end, input) {
  return Match2(
    Take([start], input),
    (_, Rest2) => Match2(
      Until([NewLine, end], Rest2),
      (Until2, UntilRest) => Match2(Take([end], UntilRest), (_2, EndRest) => [`${Until2}`, EndRest], () => []),
      // fail: did not match End
      () => []
    ),
    // fail: did not match Until
    () => []
  );
}
function Span(start, end, multiLine, input) {
  return multiLine ? MultiLine(start, end, Trim(input)) : SingleLine(start, end, Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/string.mjs
function TakeInitial2(quotes, input) {
  return Take(quotes, input);
}
function TakeSpan(quote, input) {
  return Span(quote, quote, false, input);
}
function TakeString(quotes, input) {
  return Match2(TakeInitial2(quotes, input), (Initial2, InitialRest) => TakeSpan(Initial2, `${Initial2}${InitialRest}`), () => []);
}
function String3(quotes, input) {
  return TakeString(quotes, Trim(input));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/token/until_1.mjs
function Until_1(end, input) {
  return Match2(Until(end, input), (Until2, UntilRest) => IsEqual(Until2, "") ? [] : [Until2, UntilRest], () => []);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/parser.mjs
var If = (result2, left, right = () => []) => result2.length === 2 ? left(result2) : right();
var GenericParameterExtendsEquals = (input) => If(If(Ident(input), ([_0, input2]) => If(Const("extends", input2), ([_1, input3]) => If(Type(input3), ([_2, input4]) => If(Const("=", input4), ([_3, input5]) => If(Type(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [GenericParameterExtendsEqualsMapping(_0), input2]);
var GenericParameterExtends = (input) => If(If(Ident(input), ([_0, input2]) => If(Const("extends", input2), ([_1, input3]) => If(Type(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [GenericParameterExtendsMapping(_0), input2]);
var GenericParameterEquals = (input) => If(If(Ident(input), ([_0, input2]) => If(Const("=", input2), ([_1, input3]) => If(Type(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [GenericParameterEqualsMapping(_0), input2]);
var GenericParameterIdentifier = (input) => If(Ident(input), ([_0, input2]) => [GenericParameterIdentifierMapping(_0), input2]);
var GenericParameter = (input) => If(If(GenericParameterExtendsEquals(input), ([_0, input2]) => [_0, input2], () => If(GenericParameterExtends(input), ([_0, input2]) => [_0, input2], () => If(GenericParameterEquals(input), ([_0, input2]) => [_0, input2], () => If(GenericParameterIdentifier(input), ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [GenericParameterMapping(_0), input2]);
var GenericParameterList_0 = (input, result2 = []) => If(If(Const(",", input), ([_0, input2]) => If(GenericParameter(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => GenericParameterList_0(input2, [...result2, _0]), () => [result2, input]);
var GenericParameterList = (input) => If(If(If(GenericParameter(input), ([_0, input2]) => If(GenericParameterList_0(input2), ([_1, input3]) => If(If(Const(",", input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [GenericParameterListMapping(_0), input2]);
var GenericParameters = (input) => If(If(Const("<", input), ([_0, input2]) => If(GenericParameterList(input2), ([_1, input3]) => If(Const(">", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [GenericParametersMapping(_0), input2]);
var GenericCallArgumentList_0 = (input, result2 = []) => If(If(Const(",", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => GenericCallArgumentList_0(input2, [...result2, _0]), () => [result2, input]);
var GenericCallArgumentList = (input) => If(If(If(Type(input), ([_0, input2]) => If(GenericCallArgumentList_0(input2), ([_1, input3]) => If(If(Const(",", input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [GenericCallArgumentListMapping(_0), input2]);
var GenericCallArguments = (input) => If(If(Const("<", input), ([_0, input2]) => If(GenericCallArgumentList(input2), ([_1, input3]) => If(Const(">", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [GenericCallArgumentsMapping(_0), input2]);
var GenericCall = (input) => If(If(Ident(input), ([_0, input2]) => If(GenericCallArguments(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [GenericCallMapping(_0), input2]);
var OptionalSemiColon = (input) => If(If(If(Const(";", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [OptionalSemiColonMapping(_0), input2]);
var KeywordString = (input) => If(Const("string", input), ([_0, input2]) => [KeywordStringMapping(_0), input2]);
var KeywordNumber = (input) => If(Const("number", input), ([_0, input2]) => [KeywordNumberMapping(_0), input2]);
var KeywordBoolean = (input) => If(Const("boolean", input), ([_0, input2]) => [KeywordBooleanMapping(_0), input2]);
var KeywordUndefined = (input) => If(Const("undefined", input), ([_0, input2]) => [KeywordUndefinedMapping(_0), input2]);
var KeywordNull = (input) => If(Const("null", input), ([_0, input2]) => [KeywordNullMapping(_0), input2]);
var KeywordInteger = (input) => If(Const("integer", input), ([_0, input2]) => [KeywordIntegerMapping(_0), input2]);
var KeywordBigInt = (input) => If(Const("bigint", input), ([_0, input2]) => [KeywordBigIntMapping(_0), input2]);
var KeywordUnknown = (input) => If(Const("unknown", input), ([_0, input2]) => [KeywordUnknownMapping(_0), input2]);
var KeywordAny = (input) => If(Const("any", input), ([_0, input2]) => [KeywordAnyMapping(_0), input2]);
var KeywordObject = (input) => If(Const("object", input), ([_0, input2]) => [KeywordObjectMapping(_0), input2]);
var KeywordNever = (input) => If(Const("never", input), ([_0, input2]) => [KeywordNeverMapping(_0), input2]);
var KeywordSymbol = (input) => If(Const("symbol", input), ([_0, input2]) => [KeywordSymbolMapping(_0), input2]);
var KeywordVoid = (input) => If(Const("void", input), ([_0, input2]) => [KeywordVoidMapping(_0), input2]);
var KeywordThis = (input) => If(Const("this", input), ([_0, input2]) => [KeywordThisMapping(_0), input2]);
var TemplateInterpolate = (input) => If(If(Const("${", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Const("}", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [TemplateInterpolateMapping(_0), input2]);
var TemplateSpan = (input) => If(Until(["${", "`"], input), ([_0, input2]) => [TemplateSpanMapping(_0), input2]);
var TemplateBody = (input) => If(If(If(TemplateSpan(input), ([_0, input2]) => If(TemplateInterpolate(input2), ([_1, input3]) => If(TemplateBody(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If(If(TemplateSpan(input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If(If(TemplateSpan(input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => []))), ([_0, input2]) => [TemplateBodyMapping(_0), input2]);
var TemplateLiteralTypes = (input) => If(If(Const("`", input), ([_0, input2]) => If(TemplateBody(input2), ([_1, input3]) => If(Const("`", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [TemplateLiteralTypesMapping(_0), input2]);
var TemplateLiteral = (input) => If(TemplateLiteralTypes(input), ([_0, input2]) => [TemplateLiteralMapping(_0), input2]);
var Dependent2 = (input) => If(If(If(Const("if", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Const("then", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => If(Const("else", input5), ([_4, input6]) => If(Type(input6), ([_5, input7]) => [[_0, _1, _2, _3, _4, _5], input7])))))), ([_0, input2]) => [_0, input2], () => If(If(Const("if", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Const("then", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [DependentMapping(_0), input2]);
var LiteralBigInt = (input) => If(BigInt3(input), ([_0, input2]) => [LiteralBigIntMapping(_0), input2]);
var LiteralBoolean = (input) => If(If(Const("true", input), ([_0, input2]) => [_0, input2], () => If(Const("false", input), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [LiteralBooleanMapping(_0), input2]);
var LiteralNumber = (input) => If(Number3(input), ([_0, input2]) => [LiteralNumberMapping(_0), input2]);
var LiteralString = (input) => If(String3(["'", '"'], input), ([_0, input2]) => [LiteralStringMapping(_0), input2]);
var KeyOf = (input) => If(If(If(Const("keyof", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [KeyOfMapping(_0), input2]);
var IndexArray_0 = (input, result2 = []) => If(If(If(Const("[", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Const("]", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If(If(Const("[", input), ([_0, input2]) => If(Const("]", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => IndexArray_0(input2, [...result2, _0]), () => [result2, input]);
var IndexArray = (input) => If(IndexArray_0(input), ([_0, input2]) => [IndexArrayMapping(_0), input2]);
var Extends2 = (input) => If(If(If(Const("extends", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Const("?", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => If(Const(":", input5), ([_4, input6]) => If(Type(input6), ([_5, input7]) => [[_0, _1, _2, _3, _4, _5], input7])))))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ExtendsMapping(_0), input2]);
var Base = (input) => If(If(If(Const("(", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Const(")", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If(KeywordString(input), ([_0, input2]) => [_0, input2], () => If(KeywordNumber(input), ([_0, input2]) => [_0, input2], () => If(KeywordBoolean(input), ([_0, input2]) => [_0, input2], () => If(KeywordUndefined(input), ([_0, input2]) => [_0, input2], () => If(KeywordNull(input), ([_0, input2]) => [_0, input2], () => If(KeywordInteger(input), ([_0, input2]) => [_0, input2], () => If(KeywordBigInt(input), ([_0, input2]) => [_0, input2], () => If(KeywordUnknown(input), ([_0, input2]) => [_0, input2], () => If(KeywordAny(input), ([_0, input2]) => [_0, input2], () => If(KeywordObject(input), ([_0, input2]) => [_0, input2], () => If(KeywordNever(input), ([_0, input2]) => [_0, input2], () => If(KeywordSymbol(input), ([_0, input2]) => [_0, input2], () => If(KeywordVoid(input), ([_0, input2]) => [_0, input2], () => If(KeywordThis(input), ([_0, input2]) => [_0, input2], () => If(LiteralBigInt(input), ([_0, input2]) => [_0, input2], () => If(LiteralBoolean(input), ([_0, input2]) => [_0, input2], () => If(LiteralNumber(input), ([_0, input2]) => [_0, input2], () => If(LiteralString(input), ([_0, input2]) => [_0, input2], () => If(TemplateLiteral(input), ([_0, input2]) => [_0, input2], () => If(Dependent2(input), ([_0, input2]) => [_0, input2], () => If(_Object_2(input), ([_0, input2]) => [_0, input2], () => If(_Tuple_(input), ([_0, input2]) => [_0, input2], () => If(_Constructor_(input), ([_0, input2]) => [_0, input2], () => If(_Function_2(input), ([_0, input2]) => [_0, input2], () => If(_Mapped_(input), ([_0, input2]) => [_0, input2], () => If(GenericCall(input), ([_0, input2]) => [_0, input2], () => If(Reference(input), ([_0, input2]) => [_0, input2], () => [])))))))))))))))))))))))))))), ([_0, input2]) => [BaseMapping(_0), input2]);
var With = (input) => If(If(If(Const("with", input), ([_0, input2]) => If(WithObject(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [WithMapping(_0), input2]);
var Factor = (input) => If(If(KeyOf(input), ([_0, input2]) => If(Base(input2), ([_1, input3]) => If(IndexArray(input3), ([_2, input4]) => If(Extends2(input4), ([_3, input5]) => If(With(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [FactorMapping(_0), input2]);
var ExprTermTail = (input) => If(If(If(Const("&", input), ([_0, input2]) => If(Factor(input2), ([_1, input3]) => If(ExprTermTail(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ExprTermTailMapping(_0), input2]);
var ExprTerm = (input) => If(If(Factor(input), ([_0, input2]) => If(ExprTermTail(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [ExprTermMapping(_0), input2]);
var ExprTail = (input) => If(If(If(Const("|", input), ([_0, input2]) => If(ExprTerm(input2), ([_1, input3]) => If(ExprTail(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ExprTailMapping(_0), input2]);
var Expr = (input) => If(If(ExprTerm(input), ([_0, input2]) => If(ExprTail(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [ExprMapping(_0), input2]);
var ExprReadonly = (input) => If(If(Const("readonly", input), ([_0, input2]) => If(Expr(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [ExprReadonlyMapping(_0), input2]);
var ExprPipe = (input) => If(If(Const("|", input), ([_0, input2]) => If(Expr(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [ExprPipeMapping(_0), input2]);
var GenericType = (input) => If(If(GenericParameters(input), ([_0, input2]) => If(Const("=", input2), ([_1, input3]) => If(Type(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [GenericTypeMapping(_0), input2]);
var InferType = (input) => If(If(If(Const("infer", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => If(Const("extends", input3), ([_2, input4]) => If(Expr(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [_0, input2], () => If(If(Const("infer", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [InferTypeMapping(_0), input2]);
var Type = (input) => If(If(InferType(input), ([_0, input2]) => [_0, input2], () => If(ExprPipe(input), ([_0, input2]) => [_0, input2], () => If(ExprReadonly(input), ([_0, input2]) => [_0, input2], () => If(Expr(input), ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [TypeMapping(_0), input2]);
var PropertyKeyNumber = (input) => If(Number3(input), ([_0, input2]) => [PropertyKeyNumberMapping(_0), input2]);
var PropertyKeyIdent = (input) => If(Ident(input), ([_0, input2]) => [PropertyKeyIdentMapping(_0), input2]);
var PropertyKeyQuoted = (input) => If(String3(["'", '"'], input), ([_0, input2]) => [PropertyKeyQuotedMapping(_0), input2]);
var PropertyKeyIndex = (input) => If(If(Const("[", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => If(Const(":", input3), ([_2, input4]) => If(If(KeywordInteger(input4), ([_02, input5]) => [_02, input5], () => If(KeywordNumber(input4), ([_02, input5]) => [_02, input5], () => If(KeywordString(input4), ([_02, input5]) => [_02, input5], () => If(KeywordSymbol(input4), ([_02, input5]) => [_02, input5], () => [])))), ([_3, input5]) => If(Const("]", input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [PropertyKeyIndexMapping(_0), input2]);
var PropertyKey = (input) => If(If(PropertyKeyNumber(input), ([_0, input2]) => [_0, input2], () => If(PropertyKeyIdent(input), ([_0, input2]) => [_0, input2], () => If(PropertyKeyQuoted(input), ([_0, input2]) => [_0, input2], () => If(PropertyKeyIndex(input), ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [PropertyKeyMapping(_0), input2]);
var Readonly2 = (input) => If(If(If(Const("readonly", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ReadonlyMapping(_0), input2]);
var Optional3 = (input) => If(If(If(Const("?", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [OptionalMapping(_0), input2]);
var Property = (input) => If(If(Readonly2(input), ([_0, input2]) => If(PropertyKey(input2), ([_1, input3]) => If(Optional3(input3), ([_2, input4]) => If(Const(":", input4), ([_3, input5]) => If(Type(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [PropertyMapping(_0), input2]);
var PropertyDelimiter = (input) => If(If(If(Const(",", input), ([_0, input2]) => If(Const("\n", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const(";", input), ([_0, input2]) => If(Const("\n", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const(",", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If(If(Const(";", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If(If(Const("\n", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => []))))), ([_0, input2]) => [PropertyDelimiterMapping(_0), input2]);
var PropertyList_0 = (input, result2 = []) => If(If(PropertyDelimiter(input), ([_0, input2]) => If(Property(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => PropertyList_0(input2, [...result2, _0]), () => [result2, input]);
var PropertyList = (input) => If(If(If(Property(input), ([_0, input2]) => If(PropertyList_0(input2), ([_1, input3]) => If(If(PropertyDelimiter(input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [PropertyListMapping(_0), input2]);
var Properties = (input) => If(If(Const("{", input), ([_0, input2]) => If(PropertyList(input2), ([_1, input3]) => If(Const("}", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [PropertiesMapping(_0), input2]);
var _Object_2 = (input) => If(Properties(input), ([_0, input2]) => [_Object_Mapping(_0), input2]);
var ElementNamed = (input) => If(If(If(Ident(input), ([_0, input2]) => If(Const("?", input2), ([_1, input3]) => If(Const(":", input3), ([_2, input4]) => If(Const("readonly", input4), ([_3, input5]) => If(Type(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [_0, input2], () => If(If(Ident(input), ([_0, input2]) => If(Const(":", input2), ([_1, input3]) => If(Const("readonly", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [_0, input2], () => If(If(Ident(input), ([_0, input2]) => If(Const("?", input2), ([_1, input3]) => If(Const(":", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [_0, input2], () => If(If(Ident(input), ([_0, input2]) => If(Const(":", input2), ([_1, input3]) => If(Type(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [ElementNamedMapping(_0), input2]);
var ElementBase = (input) => If(If(ElementNamed(input), ([_0, input2]) => [_0, input2], () => If(If(Readonly2(input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => If(Optional3(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ElementBaseMapping(_0), input2]);
var Element = (input) => If(If(If(Const("...", input), ([_0, input2]) => If(ElementBase(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(ElementBase(input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ElementMapping(_0), input2]);
var ElementList_0 = (input, result2 = []) => If(If(Const(",", input), ([_0, input2]) => If(Element(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => ElementList_0(input2, [...result2, _0]), () => [result2, input]);
var ElementList = (input) => If(If(If(Element(input), ([_0, input2]) => If(ElementList_0(input2), ([_1, input3]) => If(If(Const(",", input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ElementListMapping(_0), input2]);
var _Tuple_ = (input) => If(If(Const("[", input), ([_0, input2]) => If(ElementList(input2), ([_1, input3]) => If(Const("]", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_Tuple_Mapping(_0), input2]);
var ParameterReadonlyOptional = (input) => If(If(Ident(input), ([_0, input2]) => If(Const("?", input2), ([_1, input3]) => If(Const(":", input3), ([_2, input4]) => If(Const("readonly", input4), ([_3, input5]) => If(Type(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [ParameterReadonlyOptionalMapping(_0), input2]);
var ParameterReadonly = (input) => If(If(Ident(input), ([_0, input2]) => If(Const(":", input2), ([_1, input3]) => If(Const("readonly", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [ParameterReadonlyMapping(_0), input2]);
var ParameterOptional = (input) => If(If(Ident(input), ([_0, input2]) => If(Const("?", input2), ([_1, input3]) => If(Const(":", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [ParameterOptionalMapping(_0), input2]);
var ParameterType = (input) => If(If(Ident(input), ([_0, input2]) => If(Const(":", input2), ([_1, input3]) => If(Type(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [ParameterTypeMapping(_0), input2]);
var ParameterBase = (input) => If(If(ParameterReadonlyOptional(input), ([_0, input2]) => [_0, input2], () => If(ParameterReadonly(input), ([_0, input2]) => [_0, input2], () => If(ParameterOptional(input), ([_0, input2]) => [_0, input2], () => If(ParameterType(input), ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [ParameterBaseMapping(_0), input2]);
var Parameter2 = (input) => If(If(If(Const("...", input), ([_0, input2]) => If(ParameterBase(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(ParameterBase(input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ParameterMapping(_0), input2]);
var ParameterList_0 = (input, result2 = []) => If(If(Const(",", input), ([_0, input2]) => If(Parameter2(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => ParameterList_0(input2, [...result2, _0]), () => [result2, input]);
var ParameterList = (input) => If(If(If(Parameter2(input), ([_0, input2]) => If(ParameterList_0(input2), ([_1, input3]) => If(If(Const(",", input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ParameterListMapping(_0), input2]);
var _Function_2 = (input) => If(If(Const("(", input), ([_0, input2]) => If(ParameterList(input2), ([_1, input3]) => If(Const(")", input3), ([_2, input4]) => If(Const("=>", input4), ([_3, input5]) => If(Type(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [_Function_Mapping(_0), input2]);
var _Constructor_ = (input) => If(If(Const("new", input), ([_0, input2]) => If(Const("(", input2), ([_1, input3]) => If(ParameterList(input3), ([_2, input4]) => If(Const(")", input4), ([_3, input5]) => If(Const("=>", input5), ([_4, input6]) => If(Type(input6), ([_5, input7]) => [[_0, _1, _2, _3, _4, _5], input7])))))), ([_0, input2]) => [_Constructor_Mapping(_0), input2]);
var MappedReadonly = (input) => If(If(If(Const("+", input), ([_0, input2]) => If(Const("readonly", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const("-", input), ([_0, input2]) => If(Const("readonly", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const("readonly", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [MappedReadonlyMapping(_0), input2]);
var MappedOptional = (input) => If(If(If(Const("+", input), ([_0, input2]) => If(Const("?", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const("-", input), ([_0, input2]) => If(Const("?", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const("?", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])))), ([_0, input2]) => [MappedOptionalMapping(_0), input2]);
var MappedAs = (input) => If(If(If(Const("as", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [MappedAsMapping(_0), input2]);
var _Mapped_ = (input) => If(If(Const("{", input), ([_0, input2]) => If(MappedReadonly(input2), ([_1, input3]) => If(Const("[", input3), ([_2, input4]) => If(Ident(input4), ([_3, input5]) => If(Const("in", input5), ([_4, input6]) => If(Type(input6), ([_5, input7]) => If(MappedAs(input7), ([_6, input8]) => If(Const("]", input8), ([_7, input9]) => If(MappedOptional(input9), ([_8, input10]) => If(Const(":", input10), ([_9, input11]) => If(Type(input11), ([_10, input12]) => If(OptionalSemiColon(input12), ([_11, input13]) => If(Const("}", input13), ([_12, input14]) => [[_0, _1, _2, _3, _4, _5, _6, _7, _8, _9, _10, _11, _12], input14]))))))))))))), ([_0, input2]) => [_Mapped_Mapping(_0), input2]);
var Reference = (input) => If(Ident(input), ([_0, input2]) => [ReferenceMapping(_0), input2]);
var WithBigInt = (input) => If(BigInt3(input), ([_0, input2]) => [WithBigIntMapping(_0), input2]);
var WithNumber = (input) => If(Number3(input), ([_0, input2]) => [WithNumberMapping(_0), input2]);
var WithBoolean = (input) => If(If(Const("true", input), ([_0, input2]) => [_0, input2], () => If(Const("false", input), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [WithBooleanMapping(_0), input2]);
var WithString = (input) => If(String3(['"', "'"], input), ([_0, input2]) => [WithStringMapping(_0), input2]);
var WithNull = (input) => If(Const("null", input), ([_0, input2]) => [WithNullMapping(_0), input2]);
var WithUndefined = (input) => If(Const("undefined", input), ([_0, input2]) => [WithUndefinedMapping(_0), input2]);
var WithProperty = (input) => If(If(PropertyKey(input), ([_0, input2]) => If(Const(":", input2), ([_1, input3]) => If(WithValue(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [WithPropertyMapping(_0), input2]);
var WithPropertyList_0 = (input, result2 = []) => If(If(PropertyDelimiter(input), ([_0, input2]) => If(WithProperty(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => WithPropertyList_0(input2, [...result2, _0]), () => [result2, input]);
var WithPropertyList = (input) => If(If(If(WithProperty(input), ([_0, input2]) => If(WithPropertyList_0(input2), ([_1, input3]) => If(If(PropertyDelimiter(input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [WithPropertyListMapping(_0), input2]);
var WithObject = (input) => If(If(Const("{", input), ([_0, input2]) => If(WithPropertyList(input2), ([_1, input3]) => If(Const("}", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [WithObjectMapping(_0), input2]);
var WithElementList_0 = (input, result2 = []) => If(If(Const(",", input), ([_0, input2]) => If(WithValue(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => WithElementList_0(input2, [...result2, _0]), () => [result2, input]);
var WithElementList = (input) => If(If(If(WithValue(input), ([_0, input2]) => If(WithElementList_0(input2), ([_1, input3]) => If(If(Const(",", input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [WithElementListMapping(_0), input2]);
var WithArray = (input) => If(If(Const("[", input), ([_0, input2]) => If(WithElementList(input2), ([_1, input3]) => If(Const("]", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [WithArrayMapping(_0), input2]);
var WithValue = (input) => If(If(WithBigInt(input), ([_0, input2]) => [_0, input2], () => If(WithNumber(input), ([_0, input2]) => [_0, input2], () => If(WithBoolean(input), ([_0, input2]) => [_0, input2], () => If(WithString(input), ([_0, input2]) => [_0, input2], () => If(WithNull(input), ([_0, input2]) => [_0, input2], () => If(WithUndefined(input), ([_0, input2]) => [_0, input2], () => If(WithObject(input), ([_0, input2]) => [_0, input2], () => If(WithArray(input), ([_0, input2]) => [_0, input2], () => [])))))))), ([_0, input2]) => [WithValueMapping(_0), input2]);
var PatternBigInt = (input) => If(Const("-?(?:0|[1-9][0-9]*)n", input), ([_0, input2]) => [PatternBigIntMapping(_0), input2]);
var PatternString = (input) => If(Const(".*", input), ([_0, input2]) => [PatternStringMapping(_0), input2]);
var PatternNumber = (input) => If(Const("-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?", input), ([_0, input2]) => [PatternNumberMapping(_0), input2]);
var PatternInteger = (input) => If(Const("-?(?:0|[1-9][0-9]*)", input), ([_0, input2]) => [PatternIntegerMapping(_0), input2]);
var PatternNever = (input) => If(Const("(?!)", input), ([_0, input2]) => [PatternNeverMapping(_0), input2]);
var PatternText = (input) => If(Until_1(["-?(?:0|[1-9][0-9]*)n", ".*", "-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?", "-?(?:0|[1-9][0-9]*)", "(?!)", "(", ")", "$", "|"], input), ([_0, input2]) => [PatternTextMapping(_0), input2]);
var PatternBase = (input) => If(If(PatternBigInt(input), ([_0, input2]) => [_0, input2], () => If(PatternString(input), ([_0, input2]) => [_0, input2], () => If(PatternNumber(input), ([_0, input2]) => [_0, input2], () => If(PatternInteger(input), ([_0, input2]) => [_0, input2], () => If(PatternNever(input), ([_0, input2]) => [_0, input2], () => If(PatternGroup(input), ([_0, input2]) => [_0, input2], () => If(PatternText(input), ([_0, input2]) => [_0, input2], () => []))))))), ([_0, input2]) => [PatternBaseMapping(_0), input2]);
var PatternGroup = (input) => If(If(Const("(", input), ([_0, input2]) => If(PatternBody(input2), ([_1, input3]) => If(Const(")", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [PatternGroupMapping(_0), input2]);
var PatternUnion = (input) => If(If(If(PatternTerm(input), ([_0, input2]) => If(Const("|", input2), ([_1, input3]) => If(PatternUnion(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If(If(PatternTerm(input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => []))), ([_0, input2]) => [PatternUnionMapping(_0), input2]);
var PatternTerm = (input) => If(If(PatternBase(input), ([_0, input2]) => If(PatternBody(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [PatternTermMapping(_0), input2]);
var PatternBody = (input) => If(If(PatternUnion(input), ([_0, input2]) => [_0, input2], () => If(PatternTerm(input), ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [PatternBodyMapping(_0), input2]);
var Pattern = (input) => If(If(Const("^", input), ([_0, input2]) => If(PatternBody(input2), ([_1, input3]) => If(Const("$", input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [PatternMapping(_0), input2]);
var InterfaceDeclarationHeritageList_0 = (input, result2 = []) => If(If(Const(",", input), ([_0, input2]) => If(Type(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => InterfaceDeclarationHeritageList_0(input2, [...result2, _0]), () => [result2, input]);
var InterfaceDeclarationHeritageList = (input) => If(If(If(Type(input), ([_0, input2]) => If(InterfaceDeclarationHeritageList_0(input2), ([_1, input3]) => If(If(Const(",", input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [InterfaceDeclarationHeritageListMapping(_0), input2]);
var InterfaceDeclarationHeritage = (input) => If(If(If(Const("extends", input), ([_0, input2]) => If(InterfaceDeclarationHeritageList(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [InterfaceDeclarationHeritageMapping(_0), input2]);
var InterfaceDeclarationGeneric = (input) => If(If(Const("interface", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => If(GenericParameters(input3), ([_2, input4]) => If(InterfaceDeclarationHeritage(input4), ([_3, input5]) => If(Properties(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [InterfaceDeclarationGenericMapping(_0), input2]);
var InterfaceDeclaration = (input) => If(If(Const("interface", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => If(InterfaceDeclarationHeritage(input3), ([_2, input4]) => If(Properties(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [InterfaceDeclarationMapping(_0), input2]);
var TypeAliasDeclarationGeneric = (input) => If(If(Const("type", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => If(GenericParameters(input3), ([_2, input4]) => If(Const("=", input4), ([_3, input5]) => If(Type(input5), ([_4, input6]) => [[_0, _1, _2, _3, _4], input6]))))), ([_0, input2]) => [TypeAliasDeclarationGenericMapping(_0), input2]);
var TypeAliasDeclaration = (input) => If(If(Const("type", input), ([_0, input2]) => If(Ident(input2), ([_1, input3]) => If(Const("=", input3), ([_2, input4]) => If(Type(input4), ([_3, input5]) => [[_0, _1, _2, _3], input5])))), ([_0, input2]) => [TypeAliasDeclarationMapping(_0), input2]);
var ExportKeyword = (input) => If(If(If(Const("export", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ExportKeywordMapping(_0), input2]);
var ModuleDeclarationDelimiter = (input) => If(If(If(Const(";", input), ([_0, input2]) => If(Const("\n", input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [_0, input2], () => If(If(Const(";", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => If(If(Const("\n", input), ([_0, input2]) => [[_0], input2]), ([_0, input2]) => [_0, input2], () => []))), ([_0, input2]) => [ModuleDeclarationDelimiterMapping(_0), input2]);
var ModuleDeclarationList_0 = (input, result2 = []) => If(If(ModuleDeclarationDelimiter(input), ([_0, input2]) => If(ModuleDeclaration(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => ModuleDeclarationList_0(input2, [...result2, _0]), () => [result2, input]);
var ModuleDeclarationList = (input) => If(If(If(ModuleDeclaration(input), ([_0, input2]) => If(ModuleDeclarationList_0(input2), ([_1, input3]) => If(If(ModuleDeclarationDelimiter(input3), ([_02, input4]) => [[_02], input4], () => [[], input3]), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [_0, input2], () => If([[], input], ([_0, input2]) => [_0, input2], () => [])), ([_0, input2]) => [ModuleDeclarationListMapping(_0), input2]);
var ModuleDeclaration = (input) => If(If(ExportKeyword(input), ([_0, input2]) => If(If(InterfaceDeclarationGeneric(input2), ([_02, input3]) => [_02, input3], () => If(InterfaceDeclaration(input2), ([_02, input3]) => [_02, input3], () => If(TypeAliasDeclarationGeneric(input2), ([_02, input3]) => [_02, input3], () => If(TypeAliasDeclaration(input2), ([_02, input3]) => [_02, input3], () => [])))), ([_1, input3]) => If(OptionalSemiColon(input3), ([_2, input4]) => [[_0, _1, _2], input4]))), ([_0, input2]) => [ModuleDeclarationMapping(_0), input2]);
var Module = (input) => If(If(ModuleDeclaration(input), ([_0, input2]) => If(ModuleDeclarationList(input2), ([_1, input3]) => [[_0, _1], input3])), ([_0, input2]) => [ModuleMapping(_0), input2]);
var Script = (input) => If(If(Module(input), ([_0, input2]) => [_0, input2], () => If(GenericType(input), ([_0, input2]) => [_0, input2], () => If(Type(input), ([_0, input2]) => [_0, input2], () => []))), ([_0, input2]) => [ScriptMapping(_0), input2]);

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/patterns/template.mjs
function ParseTemplateIntoTypes(template) {
  const parsed = TemplateLiteralTypes(`\`${template}\``);
  const result2 = guard_exports.IsEqual(parsed.length, 2) ? parsed[0] : Unreachable();
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/template_literal/encode.mjs
function JoinString(input) {
  return input.join("|");
}
function UnwrapTemplateLiteralPattern(pattern) {
  return pattern.slice(1, pattern.length - 1);
}
function EncodeLiteral(value, right, pattern) {
  return EncodeTypes(right, `${pattern}${value}`);
}
function EncodeBigInt(right, pattern) {
  return EncodeTypes(right, `${pattern}${BigIntPattern}`);
}
function EncodeInteger(right, pattern) {
  return EncodeTypes(right, `${pattern}${IntegerPattern}`);
}
function EncodeNumber(right, pattern) {
  return EncodeTypes(right, `${pattern}${NumberPattern}`);
}
function EncodeBoolean(right, pattern) {
  return EncodeType(Union([Literal("false"), Literal("true")]), right, pattern);
}
function EncodeString(right, pattern) {
  return EncodeTypes(right, `${pattern}${StringPattern}`);
}
function EncodeTemplateLiteral(templatePattern, right, pattern) {
  return EncodeTypes(right, `${pattern}${UnwrapTemplateLiteralPattern(templatePattern)}`);
}
function EncodeTemplateLiteralDeferred(types, right, pattern) {
  const templateLiteral = TemplateLiteralAction(types, {});
  const result2 = EncodeType(templateLiteral, right, pattern);
  return result2;
}
function EncodeEnum(values, right, pattern) {
  const evaluated = EvaluateEnum(values);
  return EncodeType(evaluated, right, pattern);
}
function EncodeUnion(types, right, pattern, result2 = []) {
  return guard_exports.ShiftLeft(types, (head, tail) => EncodeUnion(tail, right, pattern, [...result2, EncodeType(head, [], "")]), () => EncodeTypes(right, `${pattern}(${JoinString(result2)})`));
}
function EncodeType(type, right, pattern) {
  return IsEnum(type) ? EncodeEnum(type.enum, right, pattern) : IsInteger2(type) ? EncodeInteger(right, pattern) : IsLiteral(type) ? EncodeLiteral(type.const, right, pattern) : IsBigInt2(type) ? EncodeBigInt(right, pattern) : IsBoolean2(type) ? EncodeBoolean(right, pattern) : IsNumber2(type) ? EncodeNumber(right, pattern) : IsString2(type) ? EncodeString(right, pattern) : IsTemplateLiteral(type) ? EncodeTemplateLiteral(type.pattern, right, pattern) : IsTemplateLiteralDeferred(type) ? EncodeTemplateLiteralDeferred(type.parameters[0], right, pattern) : IsUnion(type) ? EncodeUnion(type.anyOf, right, pattern) : NeverPattern;
}
function EncodeTypes(types, pattern) {
  return guard_exports.ShiftLeft(types, (left, right) => EncodeType(left, right, pattern), () => pattern);
}
function EncodePattern(types) {
  const encoded = EncodeTypes(types, "");
  const result2 = `^${encoded}$`;
  return result2;
}
function TemplateLiteralEncode(types) {
  const pattern = EncodePattern(types);
  const result2 = TemplateLiteralCreate(pattern);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/template_literal/instantiate.mjs
function TemplateLiteralAction(types, options) {
  const result2 = CanInstantiate(types) ? memory_exports.Update(TemplateLiteralEncode(types), {}, options) : TemplateLiteralDeferred(types, options);
  return result2;
}
function TemplateLiteralInstantiate(context, state, types, options) {
  const instantiatedTypes = InstantiateTypes(context, state, types);
  return TemplateLiteralAction(instantiatedTypes, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/template_literal.mjs
function TemplateLiteralDeferred(types, options = {}) {
  return Deferred("TemplateLiteral", [types], options);
}
function IsTemplateLiteralDeferred(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "action") && guard_exports.IsEqual(value.action, "TemplateLiteral");
}
function TemplateLiteralFromTypes(types) {
  return TemplateLiteralAction(types, {});
}
function TemplateLiteralFromString(template) {
  const types = ParseTemplateIntoTypes(template);
  return TemplateLiteralFromTypes(types);
}
function TemplateLiteral2(input, options = {}) {
  const type = guard_exports.IsString(input) ? TemplateLiteralFromString(input) : TemplateLiteralFromTypes(input);
  return memory_exports.Update(type, {}, options);
}
function IsTemplateLiteral(value) {
  return IsKind(value, "TemplateLiteral");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/result.mjs
var result_exports = {};
__export(result_exports, {
  ExtendsFalse: () => ExtendsFalse,
  ExtendsTrue: () => ExtendsTrue,
  ExtendsUnion: () => ExtendsUnion,
  IsExtendsFalse: () => IsExtendsFalse,
  IsExtendsTrue: () => IsExtendsTrue,
  IsExtendsTrueLike: () => IsExtendsTrueLike,
  IsExtendsUnion: () => IsExtendsUnion,
  Match: () => Match3
});
function ExtendsUnion(inferred) {
  return memory_exports.Create({ ["~kind"]: "ExtendsUnion" }, { inferred });
}
function IsExtendsUnion(value) {
  return guard_exports.IsObject(value) && guard_exports.HasPropertyKey(value, "~kind") && guard_exports.HasPropertyKey(value, "inferred") && guard_exports.IsEqual(value["~kind"], "ExtendsUnion") && guard_exports.IsObject(value.inferred);
}
function ExtendsTrue(inferred) {
  return memory_exports.Create({ ["~kind"]: "ExtendsTrue" }, { inferred });
}
function IsExtendsTrue(value) {
  return guard_exports.IsObject(value) && guard_exports.HasPropertyKey(value, "~kind") && guard_exports.HasPropertyKey(value, "inferred") && guard_exports.IsEqual(value["~kind"], "ExtendsTrue") && guard_exports.IsObject(value.inferred);
}
function ExtendsFalse() {
  return memory_exports.Create({ ["~kind"]: "ExtendsFalse" }, {});
}
function IsExtendsFalse(value) {
  return guard_exports.IsObject(value) && guard_exports.HasPropertyKey(value, "~kind") && guard_exports.IsEqual(value["~kind"], "ExtendsFalse");
}
function IsExtendsTrueLike(value) {
  return IsExtendsUnion(value) || IsExtendsTrue(value);
}
function Match3(result2, true_, false_) {
  return IsExtendsTrueLike(result2) ? true_(result2.inferred) : false_();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/extends_right.mjs
function ExtendsRightInfer(inferred, name, left, right) {
  return Match3(ExtendsLeft(inferred, left, right), (checkInferred) => ExtendsTrue(memory_exports.Assign(memory_exports.Assign(inferred, checkInferred), { [name]: left })), () => ExtendsFalse());
}
function ExtendsRightAny(inferred, _left) {
  return ExtendsTrue(inferred);
}
function ExtendsRightDependent(inferred, left, if_, then_, else_) {
  return Match3(ExtendsLeft(inferred, left, if_), (inferred2) => Match3(ExtendsLeft(inferred2, left, then_), (inferred3) => ExtendsTrue(inferred3), () => ExtendsFalse()), () => Match3(ExtendsLeft(inferred, left, else_), (inferred2) => ExtendsTrue(inferred2), () => ExtendsFalse()));
}
function ExtendsRightEnum(inferred, left, right) {
  const evaluated = EvaluateEnum(right);
  return ExtendsLeft(inferred, left, evaluated);
}
function ExtendsRightIntersect(inferred, left, right) {
  return guard_exports.ShiftLeft(right, (head, tail) => Match3(ExtendsLeft(inferred, left, head), (inferred2) => ExtendsRightIntersect(inferred2, left, tail), () => ExtendsFalse()), () => ExtendsTrue(inferred));
}
function ExtendsRightTemplateLiteral(inferred, left, right) {
  const evaluated = EvaluateTemplateLiteral(right);
  return ExtendsLeft(inferred, left, evaluated);
}
function ExtendsRightUnion(inferred, left, right) {
  return guard_exports.ShiftLeft(right, (head, tail) => Match3(ExtendsLeft(inferred, left, head), (inferred2) => ExtendsTrue(inferred2), () => ExtendsRightUnion(inferred, left, tail)), () => ExtendsFalse());
}
function ExtendsRight(inferred, left, right) {
  return IsAny(right) ? ExtendsRightAny(inferred, left) : IsDependent(right) ? ExtendsRightDependent(inferred, left, right.if, right.then, right.else) : IsEnum(right) ? ExtendsRightEnum(inferred, left, right.enum) : IsInfer(right) ? ExtendsRightInfer(inferred, right.name, left, right.extends) : IsIntersect(right) ? ExtendsRightIntersect(inferred, left, right.allOf) : IsTemplateLiteral(right) ? ExtendsRightTemplateLiteral(inferred, left, right.pattern) : IsUnion(right) ? ExtendsRightUnion(inferred, left, right.anyOf) : IsUnknown(right) ? ExtendsTrue(inferred) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/any.mjs
function ExtendsAny(inferred, left, right) {
  return IsInfer(right) ? ExtendsRight(inferred, left, right) : IsAny(right) ? ExtendsTrue(inferred) : IsUnknown(right) ? ExtendsTrue(inferred) : ExtendsUnion(inferred);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/array.mjs
function ExtendsImmutable(left, right) {
  const isImmutableLeft = IsImmutable(left);
  const isImmutableRight = IsImmutable(right);
  return isImmutableLeft && isImmutableRight ? true : !isImmutableLeft && isImmutableRight ? true : isImmutableLeft && !isImmutableRight ? false : true;
}
function ExtendsArray(inferred, arrayLeft, left, right) {
  return IsArray2(right) ? ExtendsImmutable(arrayLeft, right) ? ExtendsLeft(inferred, left, right.items) : ExtendsFalse() : ExtendsRight(inferred, arrayLeft, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/bigint.mjs
function ExtendsBigInt(inferred, left, right) {
  return IsBigInt2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/boolean.mjs
function ExtendsBoolean(inferred, left, right) {
  return IsBoolean2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/parameters.mjs
function ParameterCompare(inferred, left, leftRest, right, rightRest) {
  const checkLeft = IsInfer(right) ? left : right;
  const checkRight = IsInfer(right) ? right : left;
  const isLeftOptional = IsOptional(left);
  const isRightOptional = IsOptional(right);
  return !isLeftOptional && isRightOptional ? ExtendsFalse() : Match3(ExtendsLeft(inferred, checkLeft, checkRight), (inferred2) => ExtendsParameters(inferred2, leftRest, rightRest), () => ExtendsFalse());
}
function ParameterRight(inferred, left, leftRest, rightRest) {
  return guard_exports.ShiftLeft(rightRest, (head, tail) => ParameterCompare(inferred, left, leftRest, head, tail), () => IsOptional(left) ? ExtendsTrue(inferred) : ExtendsFalse());
}
function ParametersLeft(inferred, left, rightRest) {
  return guard_exports.ShiftLeft(left, (head, tail) => ParameterRight(inferred, head, tail, rightRest), () => ExtendsTrue(inferred));
}
function ExtendsParameters(inferred, left, right) {
  return ParametersLeft(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/return_type.mjs
function ExtendsReturnType(inferred, left, right) {
  return IsVoid(right) ? ExtendsTrue(inferred) : ExtendsLeft(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/constructor.mjs
function ExtendsConstructor(inferred, parameters, returnType, right) {
  return IsAny(right) ? ExtendsTrue(inferred) : IsUnknown(right) ? ExtendsTrue(inferred) : IsConstructor2(right) ? Match3(ExtendsParameters(inferred, parameters, right["parameters"]), (inferred2) => ExtendsReturnType(inferred2, returnType, right["instanceType"]), () => ExtendsFalse()) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/dependent.mjs
function ExtendsDependent(inferred, if_, then_, else_, right) {
  return Match3(ExtendsLeft(inferred, if_, right), () => ExtendsLeft(inferred, then_, right), () => ExtendsLeft(inferred, else_, right));
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/enum.mjs
function ExtendsEnum(inferred, left, right) {
  const evaluated = EvaluateEnum(left);
  return ExtendsLeft(inferred, evaluated, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/function.mjs
function ExtendsFunction(inferred, parameters, returnType, right) {
  return IsAny(right) ? ExtendsTrue(inferred) : IsUnknown(right) ? ExtendsTrue(inferred) : IsFunction2(right) ? Match3(ExtendsParameters(inferred, parameters, right["parameters"]), (inferred2) => ExtendsReturnType(inferred2, returnType, right["returnType"]), () => ExtendsFalse()) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/integer.mjs
function ExtendsInteger(inferred, left, right) {
  return IsInteger2(right) ? ExtendsTrue(inferred) : IsNumber2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/intersect.mjs
function ExtendsIntersect(inferred, left, right) {
  const evaluated = EvaluateIntersect(left);
  return ExtendsLeft(inferred, evaluated, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/literal.mjs
function ExtendsLiteralValue(inferred, left, right) {
  return left === right ? ExtendsTrue(inferred) : ExtendsFalse();
}
function ExtendsLiteralBigInt(inferred, left, right) {
  return IsLiteral(right) ? ExtendsLiteralValue(inferred, left, right.const) : IsBigInt2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, Literal(left), right);
}
function ExtendsLiteralBoolean(inferred, left, right) {
  return IsLiteral(right) ? ExtendsLiteralValue(inferred, left, right.const) : IsBoolean2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, Literal(left), right);
}
function ExtendsLiteralNumber(inferred, left, right) {
  return IsLiteral(right) ? ExtendsLiteralValue(inferred, left, right.const) : IsNumber2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, Literal(left), right);
}
function ExtendsLiteralString(inferred, left, right) {
  return IsLiteral(right) ? ExtendsLiteralValue(inferred, left, right.const) : IsString2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, Literal(left), right);
}
function ExtendsLiteral(inferred, left, right) {
  return guard_exports.IsBigInt(left.const) ? ExtendsLiteralBigInt(inferred, left.const, right) : guard_exports.IsBoolean(left.const) ? ExtendsLiteralBoolean(inferred, left.const, right) : guard_exports.IsNumber(left.const) ? ExtendsLiteralNumber(inferred, left.const, right) : guard_exports.IsString(left.const) ? ExtendsLiteralString(inferred, left.const, right) : Unreachable();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/never.mjs
function ExtendsNever(inferred, left, right) {
  return IsInfer(right) ? ExtendsRight(inferred, left, right) : ExtendsTrue(inferred);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/null.mjs
function ExtendsNull(inferred, left, right) {
  return IsNull2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/number.mjs
function ExtendsNumber(inferred, left, right) {
  return IsNumber2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/object.mjs
function ExtendsPropertyOptional(inferred, left, right) {
  return IsOptional(left) ? IsOptional(right) ? ExtendsTrue(inferred) : ExtendsFalse() : ExtendsTrue(inferred);
}
function ExtendsProperty(inferred, left, right) {
  return (
    // Right TInfer<TNever> is TExtendsFalse
    IsInfer(right) && IsNever(right.extends) ? ExtendsFalse() : Match3(ExtendsLeft(inferred, left, right), (inferred2) => ExtendsPropertyOptional(inferred2, left, right), () => ExtendsFalse())
  );
}
function ExtractInferredProperties(keys, properties) {
  return keys.reduce((result2, key) => {
    return key in properties ? IsExtendsTrueLike(properties[key]) ? { ...result2, ...properties[key].inferred } : Unreachable() : Unreachable();
  }, {});
}
function ExtendsPropertiesComparer(inferred, left, right) {
  const properties = {};
  for (const rightKey of guard_exports.Keys(right)) {
    properties[rightKey] = rightKey in left ? ExtendsProperty({}, left[rightKey], right[rightKey]) : IsOptional(right[rightKey]) ? IsInfer(right[rightKey]) ? ExtendsTrue(memory_exports.Assign(inferred, { [right[rightKey].name]: right[rightKey].extends })) : ExtendsTrue(inferred) : ExtendsFalse();
  }
  const checked = guard_exports.Values(properties).every((result2) => IsExtendsTrueLike(result2));
  const extracted = checked ? ExtractInferredProperties(guard_exports.Keys(properties), properties) : {};
  return checked ? ExtendsTrue(extracted) : ExtendsFalse();
}
function ExtendsProperties(inferred, left, right) {
  const compared = ExtendsPropertiesComparer(inferred, left, right);
  return IsExtendsTrueLike(compared) ? ExtendsTrue(memory_exports.Assign(inferred, compared.inferred)) : ExtendsFalse();
}
function ExtendsObjectToObject(inferred, left, right) {
  return ExtendsProperties(inferred, left, right);
}
function RecordMergeInferred(left, right) {
  return guard_exports.Keys(right).reduce((result2, key) => {
    return {
      ...result2,
      [key]: guard_exports.HasPropertyKey(left, key) ? IsUnion(result2[key]) ? Union([...result2[key].anyOf, right[key]]) : Union([left[key], right[key]]) : right[key]
    };
  }, left);
}
function ExtendsRecordComparer(properties, keys, type, result2) {
  return guard_exports.ShiftLeft(keys, (left, right) => Match3(ExtendsLeft({}, properties[left], type), (inferred) => ExtendsRecordComparer(properties, right, type, RecordMergeInferred(result2, inferred)), () => ExtendsFalse()), () => ExtendsTrue(result2));
}
function ExtendsObjectToRecord(inferred, properties, _pattern, value) {
  const keys = guard_exports.Keys(properties);
  const result2 = ExtendsRecordComparer(properties, keys, value, inferred);
  return result2;
}
function ExtendsObject(inferred, left, right) {
  return IsRecord(right) ? ExtendsObjectToRecord(inferred, left, RecordPattern(right), RecordValue(right)) : IsObject2(right) ? ExtendsObjectToObject(inferred, left, right.properties) : ExtendsRight(inferred, _Object_(left), right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/record.mjs
function FromObject(inferred, properties) {
  return guard_exports.IsEqual(guard_exports.Keys(properties).length, 0) ? ExtendsTrue(inferred) : ExtendsFalse();
}
function FromRecord(inferred, _leftKey, leftValue, _rightKey, rightValue) {
  return ExtendsLeft(inferred, leftValue, rightValue);
}
function ExtendsRecord(inferred, leftPattern, leftValue, right) {
  return IsRecord(right) ? FromRecord(inferred, RecordPatternToType(leftPattern), leftValue, RecordPatternToType(RecordPattern(right)), RecordValue(right)) : IsObject2(right) ? FromObject(inferred, right.properties) : IsAny(right) ? ExtendsTrue(inferred) : IsUnknown(right) ? ExtendsTrue(inferred) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/string.mjs
function ExtendsString(inferred, left, right) {
  return IsString2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/symbol.mjs
function ExtendsSymbol(inferred, left, right) {
  return IsSymbol2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/template_literal.mjs
function ExtendsTemplateLiteral(inferred, left, right) {
  const evaluated = EvaluateTemplateLiteral(left);
  return ExtendsLeft(inferred, evaluated, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/inference.mjs
function Inferrable(name, type) {
  return memory_exports.Create({ "~kind": "Inferrable" }, { name, type }, {});
}
function IsInferable(value) {
  return guard_exports.IsObject(value) && guard_exports.HasPropertyKey(value, "~kind") && guard_exports.HasPropertyKey(value, "name") && guard_exports.HasPropertyKey(value, "type") && guard_exports.IsEqual(value["~kind"], "Inferrable") && guard_exports.IsString(value.name) && guard_exports.IsObject(value.type);
}
function TryRestInferable(type) {
  return IsRest(type) ? IsInfer(type.items) ? IsArray2(type.items.extends) ? Inferrable(type.items.name, type.items.extends.items) : IsUnknown(type.items.extends) ? Inferrable(type.items.name, type.items.extends) : void 0 : Unreachable() : void 0;
}
function TryInferable(type) {
  return IsInfer(type) ? Inferrable(type.name, type.extends) : void 0;
}
function TryInferResults(rest, right) {
  const result2 = [];
  for (const head of rest) {
    if (!IsExtendsTrueLike(ExtendsLeft({}, head, right)))
      return void 0;
    result2.push(head);
  }
  return result2;
}
function InferTupleResult(inferred, name, left, right) {
  const results = TryInferResults(left, right);
  return guard_exports.IsArray(results) ? ExtendsTrue(memory_exports.Assign(inferred, { [name]: Tuple(results) })) : ExtendsFalse();
}
function InferUnionResult(inferred, name, left, right) {
  const results = TryInferResults(left, right);
  return guard_exports.IsArray(results) ? ExtendsTrue(memory_exports.Assign(inferred, { [name]: Union(results) })) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/tuple.mjs
function Reverse(types) {
  return [...types].reverse();
}
function ApplyReverse(types, reversed) {
  return reversed ? Reverse(types) : types;
}
function Reversed(types) {
  const first = types.length > 0 ? types[0] : void 0;
  const inferrable = IsSchema(first) ? TryRestInferable(first) : void 0;
  return IsSchema(inferrable);
}
function ElementsCompare(inferred, reversed, left, leftRest, right, rightRest) {
  return Match3(ExtendsLeft(inferred, left, right), (checkInferred) => Elements(checkInferred, reversed, leftRest, rightRest), () => ExtendsFalse());
}
function ElementsLeft(inferred, reversed, leftRest, right, rightRest) {
  const inferable = TryRestInferable(right);
  return (
    // Rest Inferrable Right Means we delegate to TInferTupleResult to Generate a Result
    IsInferable(inferable) ? InferTupleResult(inferred, inferable["name"], ApplyReverse(leftRest, reversed), inferable["type"]) : guard_exports.ShiftLeft(leftRest, (head, tail) => ElementsCompare(inferred, reversed, head, tail, right, rightRest), () => ExtendsFalse())
  );
}
function ElementsRight(inferred, reversed, leftRest, rightRest) {
  return guard_exports.ShiftLeft(rightRest, (head, tail) => ElementsLeft(inferred, reversed, leftRest, head, tail), () => guard_exports.IsEqual(leftRest.length, 0) ? ExtendsTrue(inferred) : ExtendsFalse());
}
function Elements(inferred, reversed, leftRest, rightRest) {
  return ElementsRight(inferred, reversed, leftRest, rightRest);
}
function ExtendsTupleToTuple(inferred, left, right) {
  const instantiatedRight = InstantiateElements(inferred, State([], []), right);
  const reversed = Reversed(instantiatedRight);
  return Elements(inferred, reversed, ApplyReverse(left, reversed), ApplyReverse(instantiatedRight, reversed));
}
function ExtendsTupleToArrayReduce(inferred, left, right) {
  for (const head of left) {
    const result2 = ExtendsLeft(inferred, head, right);
    if (!IsExtendsTrueLike(result2))
      return result2;
    inferred = result2.inferred;
  }
  return ExtendsTrue(inferred);
}
function ExtendsTupleToArray(inferred, left, right) {
  const inferrable = TryInferable(right);
  return IsInferable(inferrable) ? InferUnionResult(inferred, inferrable["name"], left, inferrable["type"]) : ExtendsTupleToArrayReduce(inferred, left, right);
}
function ExtendsTuple(inferred, left, right) {
  const instantiatedLeft = InstantiateElements(inferred, State([], []), left);
  return IsTuple(right) ? ExtendsTupleToTuple(inferred, instantiatedLeft, right.items) : IsArray2(right) ? ExtendsTupleToArray(inferred, instantiatedLeft, right.items) : ExtendsRight(inferred, Tuple(instantiatedLeft), right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/undefined.mjs
function ExtendsUndefined(inferred, left, right) {
  return IsVoid(right) ? ExtendsTrue(inferred) : IsUndefined2(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/union.mjs
function ExtendsUnionSome(inferred, type, unionTypes) {
  return guard_exports.ShiftLeft(unionTypes, (head, tail) => Match3(ExtendsLeft(inferred, type, head), (inferred2) => ExtendsTrue(inferred2), () => ExtendsUnionSome(inferred, type, tail)), () => ExtendsFalse());
}
function ExtendsUnionLeft(inferred, left, right) {
  return guard_exports.ShiftLeft(left, (head, tail) => Match3(ExtendsUnionSome(inferred, head, right), (inferred2) => ExtendsUnionLeft(inferred2, tail, right), () => ExtendsFalse()), () => ExtendsTrue(inferred));
}
function ExtendsUnion2(inferred, left, right) {
  const inferrable = TryInferable(right);
  return IsInferable(inferrable) ? InferUnionResult(inferred, inferrable.name, left, inferrable.type) : IsUnion(right) ? ExtendsUnionLeft(inferred, left, right.anyOf) : ExtendsUnionLeft(inferred, left, [right]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/unknown.mjs
function ExtendsUnknown(inferred, left, right) {
  return IsInfer(right) ? ExtendsRight(inferred, left, right) : IsAny(right) ? ExtendsTrue(inferred) : IsUnknown(right) ? ExtendsTrue(inferred) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/void.mjs
function ExtendsVoid(inferred, left, right) {
  return IsVoid(right) ? ExtendsTrue(inferred) : ExtendsRight(inferred, left, right);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/extends_left.mjs
function ExtendsLeft(inferred, left, right) {
  return IsAny(left) ? ExtendsAny(inferred, left, right) : IsArray2(left) ? ExtendsArray(inferred, left, left.items, right) : IsBigInt2(left) ? ExtendsBigInt(inferred, left, right) : IsBoolean2(left) ? ExtendsBoolean(inferred, left, right) : IsConstructor2(left) ? ExtendsConstructor(inferred, left.parameters, left.instanceType, right) : IsDependent(left) ? ExtendsDependent(inferred, left.if, left.then, left.else, right) : IsEnum(left) ? ExtendsEnum(inferred, left.enum, right) : IsFunction2(left) ? ExtendsFunction(inferred, left.parameters, left.returnType, right) : IsInteger2(left) ? ExtendsInteger(inferred, left, right) : IsIntersect(left) ? ExtendsIntersect(inferred, left.allOf, right) : IsLiteral(left) ? ExtendsLiteral(inferred, left, right) : IsNever(left) ? ExtendsNever(inferred, left, right) : IsNull2(left) ? ExtendsNull(inferred, left, right) : IsNumber2(left) ? ExtendsNumber(inferred, left, right) : IsObject2(left) ? ExtendsObject(inferred, left.properties, right) : IsRecord(left) ? ExtendsRecord(inferred, RecordPattern(left), RecordValue(left), right) : IsString2(left) ? ExtendsString(inferred, left, right) : IsSymbol2(left) ? ExtendsSymbol(inferred, left, right) : IsTemplateLiteral(left) ? ExtendsTemplateLiteral(inferred, left.pattern, right) : IsTuple(left) ? ExtendsTuple(inferred, left.items, right) : IsUndefined2(left) ? ExtendsUndefined(inferred, left, right) : IsUnion(left) ? ExtendsUnion2(inferred, left.anyOf, right) : IsUnknown(left) ? ExtendsUnknown(inferred, left, right) : IsVoid(left) ? ExtendsVoid(inferred, left, right) : ExtendsFalse();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/interface/instantiate.mjs
function InterfaceOperation(heritage, properties) {
  const result2 = EvaluateIntersect([...heritage, _Object_(properties)]);
  return result2;
}
function InterfaceAction(heritage, properties, options) {
  const result2 = CanInstantiate(heritage) ? memory_exports.Update(InterfaceOperation(heritage, properties), {}, options) : InterfaceDeferred(heritage, properties, options);
  return result2;
}
function InterfaceInstantiate(context, state, heritage, properties, options) {
  const instantiatedHeritage = InstantiateTypes(context, state, heritage);
  const instantiatedProperties = InstantiateProperties(context, state, properties);
  return InterfaceAction(instantiatedHeritage, instantiatedProperties, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/interface.mjs
function InterfaceDeferred(heritage, properties, options = {}) {
  return Deferred("Interface", [heritage, properties], options);
}
function IsInterfaceDeferred(value) {
  return IsSchema(value) && guard_exports.HasPropertyKey(value, "action") && guard_exports.IsEqual(value.action, "Interface");
}
function Interface(heritage, properties, options = {}) {
  return InterfaceAction(heritage, properties, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/cyclic/check.mjs
function FromRef(stack, context, ref) {
  return stack.includes(ref) ? true : FromType3([...stack, ref], context, context[ref]);
}
function FromProperties(stack, context, properties) {
  const types = PropertyValues(properties);
  return FromTypes2(stack, context, types);
}
function FromTypes2(stack, context, types) {
  return guard_exports.ShiftLeft(types, (left, right) => FromType3(stack, context, left) ? true : FromTypes2(stack, context, right), () => false);
}
function FromType3(stack, context, type) {
  return IsRef(type) ? FromRef(stack, context, type.$ref) : IsArray2(type) ? FromType3(stack, context, type.items) : IsConstructor2(type) ? FromTypes2(stack, context, [...type.parameters, type.instanceType]) : IsFunction2(type) ? FromTypes2(stack, context, [...type.parameters, type.returnType]) : IsInterfaceDeferred(type) ? FromProperties(stack, context, type.parameters[1]) : IsIntersect(type) ? FromTypes2(stack, context, type.allOf) : IsObject2(type) ? FromProperties(stack, context, type.properties) : IsUnion(type) ? FromTypes2(stack, context, type.anyOf) : IsTuple(type) ? FromTypes2(stack, context, type.items) : IsRecord(type) ? FromType3(stack, context, RecordValue(type)) : false;
}
function CyclicCheck(stack, context, type) {
  const result2 = FromType3(stack, context, type);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/cyclic/candidates.mjs
function ResolveCandidateKeys(context, keys) {
  return keys.reduce((result2, left) => {
    return CyclicCheck([left], context, context[left]) ? [...result2, left] : result2;
  }, []);
}
function CyclicCandidates(context) {
  const keys = PropertyKeys(context);
  const result2 = ResolveCandidateKeys(context, keys);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/cyclic/dependencies.mjs
function FromRef2(context, ref, result2) {
  return result2.includes(ref) ? result2 : ref in context ? FromType4(context, context[ref], [...result2, ref]) : Unreachable();
}
function FromProperties2(context, properties, result2) {
  const types = PropertyValues(properties);
  return FromTypes3(context, types, result2);
}
function FromTypes3(context, types, result2) {
  return types.reduce((result3, left) => {
    return FromType4(context, left, result3);
  }, result2);
}
function FromType4(context, type, result2) {
  return IsRef(type) ? FromRef2(context, type.$ref, result2) : IsArray2(type) ? FromType4(context, type.items, result2) : IsConstructor2(type) ? FromTypes3(context, [...type.parameters, type.instanceType], result2) : IsFunction2(type) ? FromTypes3(context, [...type.parameters, type.returnType], result2) : IsInterfaceDeferred(type) ? FromProperties2(context, type.parameters[1], result2) : IsIntersect(type) ? FromTypes3(context, type.allOf, result2) : IsObject2(type) ? FromProperties2(context, type.properties, result2) : IsUnion(type) ? FromTypes3(context, type.anyOf, result2) : IsTuple(type) ? FromTypes3(context, type.items, result2) : IsRecord(type) ? FromType4(context, RecordValue(type), result2) : result2;
}
function CyclicDependencies(context, key, type) {
  const result2 = FromType4(context, type, [key]);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/cyclic/extends.mjs
function FromRef3(_ref) {
  return Any();
}
function FromProperties3(properties) {
  return guard_exports.Keys(properties).reduce((result2, key) => {
    return { ...result2, [key]: FromType5(properties[key]) };
  }, {});
}
function FromTypes4(types) {
  return types.reduce((result2, left) => {
    return [...result2, FromType5(left)];
  }, []);
}
function FromType5(type) {
  return IsRef(type) ? FromRef3(type.$ref) : IsArray2(type) ? _Array_(FromType5(type.items), ArrayOptions(type)) : IsConstructor2(type) ? Constructor(FromTypes4(type.parameters), FromType5(type.instanceType)) : IsFunction2(type) ? _Function_(FromTypes4(type.parameters), FromType5(type.returnType)) : IsIntersect(type) ? Intersect(FromTypes4(type.allOf)) : IsObject2(type) ? _Object_(FromProperties3(type.properties)) : IsRecord(type) ? Record(RecordKey(type), FromType5(RecordValue(type))) : IsUnion(type) ? Union(FromTypes4(type.anyOf)) : IsTuple(type) ? Tuple(FromTypes4(type.items)) : type;
}
function CyclicAnyFromParameters(defs, ref) {
  return ref in defs ? FromType5(defs[ref]) : Unknown();
}
function CyclicExtends(type) {
  return CyclicAnyFromParameters(type.$defs, type.$ref);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/cyclic/instantiate.mjs
function CyclicInterface(context, heritage, properties) {
  const instantiatedHeritage = InstantiateTypes(context, State([], []), heritage);
  const instantiatedProperties = InstantiateProperties({}, State([], []), properties);
  const evaluatedInterface = EvaluateIntersect([...instantiatedHeritage, _Object_(instantiatedProperties)]);
  return evaluatedInterface;
}
function CyclicDefinitions(context, dependencies) {
  const keys = guard_exports.Keys(context).filter((key) => dependencies.includes(key));
  return keys.reduce((result2, key) => {
    const type = context[key];
    const instantiatedType = IsInterfaceDeferred(type) ? CyclicInterface(context, type.parameters[0], type.parameters[1]) : type;
    return { ...result2, [key]: instantiatedType };
  }, {});
}
function InstantiateCyclic(context, ref, type) {
  const dependencies = CyclicDependencies(context, ref, type);
  const definitions = CyclicDefinitions(context, dependencies);
  const result2 = Cyclic(definitions, ref);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/cyclic/target.mjs
function Resolve(defs, ref) {
  return ref in defs ? IsRef(defs[ref]) ? Resolve(defs, defs[ref].$ref) : defs[ref] : Never();
}
function CyclicTarget(defs, ref) {
  const result2 = Resolve(defs, ref);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/extends/extends.mjs
function Canonical(type) {
  return IsCyclic(type) ? CyclicExtends(type) : IsUnsafe(type) ? Unknown() : type;
}
function Extends(inferred, left, right) {
  const canonicalLeft = Canonical(left);
  const canonicalRight = Canonical(right);
  return ExtendsLeft(inferred, canonicalLeft, canonicalRight);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/compare.mjs
var CompareResultEqual = 0;
var CompareResultDisjoint = 1;
var CompareResultLeftInside = 2;
var CompareResultRightInside = 3;
function Compare(left, right) {
  const extendsCheck = [Extends({}, left, right), Extends({}, right, left)];
  return result_exports.IsExtendsTrueLike(extendsCheck[0]) && result_exports.IsExtendsTrueLike(extendsCheck[1]) ? CompareResultEqual : result_exports.IsExtendsTrueLike(extendsCheck[0]) && result_exports.IsExtendsFalse(extendsCheck[1]) ? CompareResultLeftInside : result_exports.IsExtendsFalse(extendsCheck[0]) && result_exports.IsExtendsTrueLike(extendsCheck[1]) ? CompareResultRightInside : CompareResultDisjoint;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/broaden.mjs
function BroadenFilter(type, types, result2 = [], all = types) {
  return guard_exports.ShiftLeft(types, (left, right) => {
    const compare = Compare(type, left);
    return guard_exports.IsEqual(compare, CompareResultLeftInside) || guard_exports.IsEqual(compare, CompareResultEqual) ? all : guard_exports.IsEqual(compare, CompareResultDisjoint) ? BroadenFilter(type, right, [...result2, left], all) : BroadenFilter(type, right, result2, all);
  }, () => [...result2, type]);
}
function BroadenType(type, types, result2) {
  const evaluated = EvaluateType(type);
  return IsAny(evaluated) ? [evaluated] : (
    // terminate (always the most broad)
    IsUnknown(evaluated) ? [evaluated] : (
      // terminate (always the most broad)
      IsNever(evaluated) ? BroadenTypes(types, result2) : (
        // ignored: never is dropped
        IsObject2(evaluated) ? BroadenTypes(types, [...result2, evaluated]) : (
          // objects are always considered (too expensive to compare)
          BroadenTypes(types, BroadenFilter(evaluated, result2))
        )
      )
    )
  );
}
function BroadenTypes(types, result2 = []) {
  return guard_exports.ShiftLeft(types, (left, right) => BroadenType(left, right, result2), () => result2);
}
function Broaden(types) {
  const broadened = BroadenTypes(types);
  const flattened = Flatten(broadened);
  return flattened;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/evaluate/instantiate.mjs
function EvaluateAction(type, options) {
  const result2 = memory_exports.Update(EvaluateType(type), {}, options);
  return result2;
}
function EvaluateInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return EvaluateAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/call/distribute_arguments.mjs
function CollectDistributionNames(expression, result2 = []) {
  return (
    // Conditional
    IsDeferred(expression) && guard_exports.IsEqual(expression.action, "Conditional") ? IsRef(expression.parameters[0]) ? CollectDistributionNames(expression.parameters[2], CollectDistributionNames(expression.parameters[3], [...result2, expression.parameters[0]["$ref"]])) : CollectDistributionNames(expression.parameters[2], CollectDistributionNames(expression.parameters[3], result2)) : IsDeferred(expression) && guard_exports.IsEqual(expression.action, "Mapped") ? IsDeferred(expression.parameters[1]) && guard_exports.IsEqual(expression.parameters[1].action, "KeyOf") && IsRef(expression.parameters[1].parameters[0]) ? [...result2, expression.parameters[1].parameters[0]["$ref"]] : result2 : result2
  );
}
function BuildDistributionArray(parameters, names) {
  return parameters.reduce((result2, left) => [...result2, names.includes(left.name)], []);
}
function ZipDistributionArray(arguments_, distributionArray, result2 = []) {
  return guard_exports.ShiftLeft(arguments_, (argumentLeft, argumentRight) => guard_exports.ShiftLeft(distributionArray, (booleanLeft, booleanRight) => ZipDistributionArray(argumentRight, booleanRight, [...result2, [booleanLeft, argumentLeft]]), () => result2), () => result2);
}
function CanonicalArgument(type) {
  return IsTemplateLiteral(type) ? EvaluateTemplateLiteral(type.pattern) : IsEnum(type) ? EvaluateEnum(type.enum) : type;
}
function Expand(type) {
  const canonicalArgument = CanonicalArgument(type);
  return IsUnion(canonicalArgument) ? [...canonicalArgument.anyOf] : [canonicalArgument];
}
function Append(current, type) {
  return current.reduce((result2, left) => [...result2, [...left, type]], []);
}
function Cross(current, variants) {
  return variants.reduce((result2, left) => {
    return [...result2, ...Append(current, left)];
  }, []);
}
function Distribute2(zipped) {
  return zipped.reduce((result2, left) => {
    return guard_exports.IsEqual(left[0], true) ? Cross(result2, Expand(left[1])) : Cross(result2, [left[1]]);
  }, [[]]);
}
function DistributeArguments(parameters, arguments_, expression) {
  const distributionNames = CollectDistributionNames(expression);
  const distributionArray = BuildDistributionArray(parameters, distributionNames);
  const zippedArguments = ZipDistributionArray(arguments_, distributionArray);
  return IsDeferred(expression) && guard_exports.IsEqual(expression.action, "Conditional") ? Distribute2(zippedArguments) : IsDeferred(expression) && guard_exports.IsEqual(expression.action, "Mapped") ? Distribute2(zippedArguments) : [arguments_];
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/call/resolve_target.mjs
function FromNotResolvable() {
  return ["(not-resolvable)", Never()];
}
function FromNotGeneric() {
  return ["(not-generic)", Never()];
}
function FromGeneric(name, parameters, expression) {
  return [name, Generic(parameters, expression)];
}
function FromRef4(context, ref, arguments_) {
  return ref in context ? FromType6(context, ref, context[ref], arguments_) : FromNotResolvable();
}
function FromType6(context, name, target, arguments_) {
  return IsGeneric(target) ? FromGeneric(name, target.parameters, target.expression) : IsRef(target) ? FromRef4(context, target.$ref, arguments_) : FromNotGeneric();
}
function ResolveTarget(context, target, arguments_) {
  return FromType6(context, "(anonymous)", target, arguments_);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/call/resolve_arguments.mjs
function AssertArgumentExtends(name, type, extends_) {
  if (IsInfer(type) || IsCall(type) || result_exports.IsExtendsTrueLike(Extends({}, type, extends_)))
    return;
  const cause = { parameter: name, expect: extends_, actual: type };
  throw new Error(`Argument for parameter ${name} does not satisfy constraint`, { cause });
}
function BindArgument(context, state, name, extends_, type) {
  const instantiatedArgument = InstantiateType(context, state, type);
  AssertArgumentExtends(name, instantiatedArgument, extends_);
  return memory_exports.Assign(context, { [name]: instantiatedArgument });
}
function BindArguments(context, state, parameterLeft, parameterRight, arguments_) {
  const instantiatedExtends = InstantiateType(context, state, parameterLeft.extends);
  const instantiatedEquals = InstantiateType(context, state, parameterLeft.equals);
  return guard_exports.ShiftLeft(arguments_, (left, right) => BindParameters(BindArgument(context, state, parameterLeft["name"], instantiatedExtends, left), state, parameterRight, right), () => BindParameters(BindArgument(context, state, parameterLeft["name"], instantiatedExtends, instantiatedEquals), state, parameterRight, []));
}
function BindParameters(context, state, parameters, arguments_) {
  return guard_exports.ShiftLeft(parameters, (left, right) => BindArguments(context, state, left, right, arguments_), () => context);
}
function ResolveArgumentsContext(context, state, parameters, arguments_) {
  return BindParameters(context, state, parameters, arguments_);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/call/instantiate.mjs
var instantiationDepth = 0;
var instantiationCount = 0;
function InstantiationAssert() {
  if (guard_exports.IsLessThan(instantiationCount, settings_exports.Get().maxInstantiationCount))
    return;
  throw Error("Type instantiation is excessively deep and possibly infinite");
}
function InstantiationIncrement() {
  InstantiationAssert();
  instantiationCount++;
  instantiationDepth++;
}
function InstantiationDecrement() {
  instantiationDepth--;
  if (guard_exports.IsEqual(instantiationDepth, 0))
    instantiationCount = 0;
}
function Peek(state) {
  const result2 = guard_exports.IsGreaterThan(state.callstack.length, 0) ? state.callstack[state.callstack.length - 1] : "";
  return result2;
}
function IsTailCall(state, name) {
  const result2 = guard_exports.IsEqual(Peek(state), name);
  return result2;
}
function CallDispatch(context, state, target, parameters, expression, arguments_) {
  InstantiationIncrement();
  try {
    const argumentsContext = ResolveArgumentsContext(context, state, parameters, arguments_);
    const returnType = InstantiateType(argumentsContext, State([...state["callstack"], target["$ref"]], state["visited"]), expression);
    return InstantiateType(argumentsContext, State([], []), returnType);
  } finally {
    InstantiationDecrement();
  }
}
function CallDistributed(context, state, target, parameters, expression, distributedArguments) {
  return distributedArguments.reduce((result2, arguments_) => {
    const returnType = CallDispatch(context, state, target, parameters, expression, arguments_);
    return [...result2, returnType];
  }, []);
}
function CallImmediate(context, state, target, parameters, expression, arguments_) {
  const distributedArguments = DistributeArguments(parameters, arguments_, expression);
  const returnTypes = CallDistributed(context, state, target, parameters, expression, distributedArguments);
  const result2 = guard_exports.IsEqual(returnTypes.length, 1) ? returnTypes[0] : EvaluateUnion(returnTypes);
  return result2;
}
function CallInstantiate(context, state, target, arguments_) {
  const instantiatedArguments = InstantiateTypes(context, state, arguments_);
  const resolved = ResolveTarget(context, target, arguments_);
  const name = resolved[0];
  const type = resolved[1];
  const result2 = IsGeneric(type) ? IsTailCall(state, name) ? CallConstruct(Ref(name), instantiatedArguments) : CallImmediate(context, state, Ref(name), type.parameters, type.expression, instantiatedArguments) : CallConstruct(target, instantiatedArguments);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/types/call.mjs
function CallConstruct(target, arguments_) {
  return memory_exports.Create({ ["~kind"]: "Call" }, { type: "call", target, arguments: arguments_ }, {});
}
function Call(target, arguments_) {
  return CallInstantiate({}, State([], []), target, arguments_);
}
function IsCall(value) {
  return IsKind(value, "Call");
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/immutable/instantiate_remove.mjs
function RemoveImmutableOperation(type) {
  return memory_exports.Discard(type, ["~immutable"]);
}
function RemoveImmutableAction(type, options) {
  const result2 = memory_exports.Update(RemoveImmutableOperation(type), {}, options);
  return result2;
}
function RemoveImmutableInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return RemoveImmutableAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/intrinsics/mapping.mjs
function ApplyMapping(mapping, value) {
  return mapping(value);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/intrinsics/from_literal.mjs
function FromLiteral3(mapping, value) {
  return guard_exports.IsString(value) ? Literal(ApplyMapping(mapping, value)) : Literal(value);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/intrinsics/from_template_literal.mjs
function FromTemplateLiteral(mapping, pattern) {
  const evaluated = EvaluateTemplateLiteral(pattern);
  const result2 = FromType7(mapping, evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/intrinsics/from_union.mjs
function FromUnion2(mapping, types) {
  const result2 = types.map((type) => FromType7(mapping, type));
  return Union(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/intrinsics/from_type.mjs
function FromType7(mapping, type) {
  return IsLiteral(type) ? FromLiteral3(mapping, type.const) : IsTemplateLiteral(type) ? FromTemplateLiteral(mapping, type.pattern) : IsUnion(type) ? FromUnion2(mapping, type.anyOf) : type;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/capitalize.mjs
function CapitalizeDeferred(type, options = {}) {
  return Deferred("Capitalize", [type], options);
}
function Capitalize(type, options = {}) {
  return CapitalizeAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/lowercase.mjs
function LowercaseDeferred(type, options = {}) {
  return Deferred("Lowercase", [type], options);
}
function Lowercase(type, options = {}) {
  return LowercaseAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/uncapitalize.mjs
function UncapitalizeDeferred(type, options = {}) {
  return Deferred("Uncapitalize", [type], options);
}
function Uncapitalize(type, options = {}) {
  return UncapitalizeAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/uppercase.mjs
function UppercaseDeferred(type, options = {}) {
  return Deferred("Uppercase", [type], options);
}
function Uppercase(type, options = {}) {
  return UppercaseAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/intrinsics/instantiate.mjs
var CapitalizeMapping = (input) => input[0].toUpperCase() + input.slice(1);
var LowercaseMapping = (input) => input.toLowerCase();
var UncapitalizeMapping = (input) => input[0].toLowerCase() + input.slice(1);
var UppercaseMapping = (input) => input.toUpperCase();
function CapitalizeAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType7(CapitalizeMapping, type), {}, options) : CapitalizeDeferred(type, options);
  return result2;
}
function LowercaseAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType7(LowercaseMapping, type), {}, options) : LowercaseDeferred(type, options);
  return result2;
}
function UncapitalizeAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType7(UncapitalizeMapping, type), {}, options) : UncapitalizeDeferred(type, options);
  return result2;
}
function UppercaseAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType7(UppercaseMapping, type), {}, options) : UppercaseDeferred(type, options);
  return result2;
}
function CapitalizeInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return CapitalizeAction(instantiatedType, options);
}
function LowercaseInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return LowercaseAction(instantiatedType, options);
}
function UncapitalizeInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return UncapitalizeAction(instantiatedType, options);
}
function UppercaseInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return UppercaseAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/conditional.mjs
function ConditionalDeferred(left, right, true_, false_, options = {}) {
  return Deferred("Conditional", [left, right, true_, false_], options);
}
function Conditional(left, right, true_, false_, options = {}) {
  return ConditionalAction({}, State([], []), left, right, true_, false_, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/conditional/instantiate.mjs
function ConditionalOperation(context, state, left, right, true_, false_) {
  const extendsResult = Extends(context, left, right);
  return result_exports.IsExtendsUnion(extendsResult) ? Union([InstantiateType(extendsResult.inferred, state, true_), InstantiateType(context, state, false_)]) : result_exports.IsExtendsTrue(extendsResult) ? InstantiateType(extendsResult.inferred, state, true_) : InstantiateType(context, state, false_);
}
function ConditionalAction(context, state, left, right, true_, false_, options) {
  const result2 = CanInstantiate([left, right]) ? memory_exports.Update(ConditionalOperation(context, state, left, right, true_, false_), {}, options) : ConditionalDeferred(left, right, true_, false_, options);
  return result2;
}
function ConditionalInstantiate(context, state, left, right, true_, false_, options) {
  const instantiatedLeft = InstantiateType(context, state, left);
  const instantiatedRight = InstantiateType(context, state, right);
  return ConditionalAction(context, state, instantiatedLeft, instantiatedRight, true_, false_, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/constructor_parameters.mjs
function ConstructorParametersDeferred(type, options = {}) {
  return Deferred("ConstructorParameters", [type], options);
}
function ConstructorParameters(type, options = {}) {
  return ConstructorParametersAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/constructor_parameters/instantiate.mjs
function ConstructorParametersOperation(type) {
  const parameters = IsConstructor2(type) ? type["parameters"] : [];
  const instantiatedParameters = InstantiateElements({}, State([], []), parameters);
  const result2 = Tuple(instantiatedParameters);
  return result2;
}
function ConstructorParametersAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(ConstructorParametersOperation(type), {}, options) : ConstructorParametersDeferred(type, options);
  return result2;
}
function ConstructorParametersInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return ConstructorParametersAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/exclude.mjs
function ExcludeDeferred(left, right, options = {}) {
  return Deferred("Exclude", [left, right], options);
}
function Exclude(left, right, options = {}) {
  return ExcludeAction(left, right, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/exclude/instantiate.mjs
function ExcludeAction(left, right, options) {
  const result2 = CanInstantiate([left, right]) ? memory_exports.Update(ExcludeOperation(left, right), {}, options) : ExcludeDeferred(left, right, options);
  return result2;
}
function ExcludeInstantiate(context, state, left, right, options) {
  const instantiatedLeft = InstantiateType(context, state, left);
  const instantiatedRight = InstantiateType(context, state, right);
  return ExcludeAction(instantiatedLeft, instantiatedRight, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/extract.mjs
function ExtractDeferred(left, right, options = {}) {
  return Deferred("Extract", [left, right], options);
}
function Extract(left, right, options = {}) {
  return ExtractAction(left, right, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/extract/operation.mjs
function ExtractType(left, right) {
  const check = Extends({}, left, right);
  const result2 = result_exports.IsExtendsTrueLike(check) ? [left] : [];
  return result2;
}
function ExtractUnion(left, right, result2 = []) {
  return guard_exports.ShiftLeft(left, (head, tail) => ExtractUnion(tail, right, [...result2, ...ExtractType(head, right)]), () => result2);
}
function ExtractOperation(left, right) {
  const evaluated = EvaluateType(left);
  const canonical = IsUnion(evaluated) ? evaluated.anyOf : [evaluated];
  const remaining = ExtractUnion(canonical, right);
  const result2 = EvaluateUnion(remaining);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/extract/instantiate.mjs
function ExtractAction(left, right, options) {
  const result2 = CanInstantiate([left, right]) ? memory_exports.Update(ExtractOperation(left, right), {}, options) : ExtractDeferred(left, right, options);
  return result2;
}
function ExtractInstantiate(context, state, left, right, options) {
  const instantiatedLeft = InstantiateType(context, state, left);
  const instantiatedRight = InstantiateType(context, state, right);
  return ExtractAction(instantiatedLeft, instantiatedRight, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/helpers/keys_to_indexer.mjs
function KeysToLiterals(keys) {
  return keys.reduce((result2, left) => {
    return IsLiteralValue(left) ? [...result2, Literal(left)] : result2;
  }, []);
}
function KeysToIndexer(keys) {
  const literals = KeysToLiterals(keys);
  const result2 = Union(literals);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/indexed.mjs
function IndexDeferred(type, indexer, options = {}) {
  return Deferred("Index", [type, indexer], options);
}
function Index(type, indexer_or_keys, options = {}) {
  const indexer = guard_exports.IsArray(indexer_or_keys) ? KeysToIndexer(indexer_or_keys) : indexer_or_keys;
  return IndexAction(type, indexer, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_cyclic.mjs
function FromCyclic(defs, ref) {
  const target = CyclicTarget(defs, ref);
  const result2 = FromType8(target);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_dependent.mjs
function FromDependent(if_, then_, else_) {
  const evaluated = EvaluateDependent(if_, then_, else_);
  const result2 = FromType8(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_intersect.mjs
function CollapseIntersectProperties(left, right) {
  const leftKeys = guard_exports.Keys(left).filter((key) => !guard_exports.HasPropertyKey(right, key));
  const rightKeys = guard_exports.Keys(right).filter((key) => !guard_exports.HasPropertyKey(left, key));
  const sharedKeys = guard_exports.Keys(left).filter((key) => guard_exports.HasPropertyKey(right, key));
  const leftProperties = leftKeys.reduce((result2, key) => ({ ...result2, [key]: left[key] }), {});
  const rightProperties = rightKeys.reduce((result2, key) => ({ ...result2, [key]: right[key] }), {});
  const sharedProperties = sharedKeys.reduce((result2, key) => ({ ...result2, [key]: EvaluatePropertyIntersect(left[key], right[key]) }), {});
  const unique = memory_exports.Assign(leftProperties, rightProperties);
  const shared = memory_exports.Assign(unique, sharedProperties);
  return shared;
}
function FromIntersect(types) {
  return types.reduce((result2, left) => {
    return CollapseIntersectProperties(result2, FromType8(left));
  }, {});
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_object.mjs
function FromObject2(properties) {
  return properties;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_tuple.mjs
function FromTuple(types) {
  const object = TupleToObject(Tuple(types));
  const result2 = FromType8(object);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_union.mjs
function CollapseUnionProperties(left, right) {
  const sharedKeys = guard_exports.Keys(left).filter((key) => key in right);
  const result2 = sharedKeys.reduce((result3, key) => {
    return { ...result3, [key]: EvaluatePropertyUnion(left[key], right[key]) };
  }, {});
  return result2;
}
function ReduceVariants(types, result2) {
  return guard_exports.ShiftLeft(types, (left, right) => ReduceVariants(right, CollapseUnionProperties(result2, FromType8(left))), () => result2);
}
function FromUnion3(types) {
  return guard_exports.ShiftLeft(types, (left, right) => ReduceVariants(right, FromType8(left)), () => Unreachable());
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/from_type.mjs
function FromType8(type) {
  return IsCyclic(type) ? FromCyclic(type.$defs, type.$ref) : IsDependent(type) ? FromDependent(type.if, type.then, type.else) : IsIntersect(type) ? FromIntersect(type.allOf) : IsUnion(type) ? FromUnion3(type.anyOf) : IsTuple(type) ? FromTuple(type.items) : IsObject2(type) ? FromObject2(type.properties) : {};
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/object/collapse.mjs
function CollapseToObject(type) {
  const properties = FromType8(type);
  const result2 = _Object_(properties);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/helpers/keys.mjs
var integerKeyPattern = new RegExp("^(?:0|[1-9][0-9]*)$");
function ConvertToIntegerKey(value) {
  const normal = `${value}`;
  return integerKeyPattern.test(normal) ? parseInt(normal) : value;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexed/from_array.mjs
function NormalizeLiteral(value) {
  return Literal(ConvertToIntegerKey(value));
}
function NormalizeIndexerTypes(types) {
  return types.map((type) => NormalizeIndexer(type));
}
function NormalizeIndexer(type) {
  return IsIntersect(type) ? Intersect(NormalizeIndexerTypes(type.allOf)) : IsUnion(type) ? Union(NormalizeIndexerTypes(type.anyOf)) : IsLiteral(type) ? NormalizeLiteral(type.const) : type;
}
function FromArray(type, indexer) {
  const normalizedIndexer = NormalizeIndexer(indexer);
  const check = Extends({}, normalizedIndexer, Number2());
  const result2 = (
    // indexer
    result_exports.IsExtendsTrueLike(check) ? type : IsLiteral(indexer) && guard_exports.IsEqual(indexer.const, "length") ? Number2() : Never()
  );
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_cyclic.mjs
function FromCyclic2(defs, ref) {
  const target = CyclicTarget(defs, ref);
  const result2 = FromType9(target);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_dependent.mjs
function FromDependent2(if_, then_, else_) {
  const evaluated = EvaluateDependent(if_, then_, else_);
  const result2 = FromType9(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_enum.mjs
function FromEnum(values) {
  const evaluated = EvaluateEnum(values);
  const result2 = FromType9(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_intersect.mjs
function FromIntersect2(types) {
  const evaluated = EvaluateIntersect(types);
  const result2 = FromType9(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_literal.mjs
function FromLiteral4(value) {
  const result2 = [`${value}`];
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_template_literal.mjs
function FromTemplateLiteral2(pattern) {
  const evaluated = EvaluateTemplateLiteral(pattern);
  const result2 = FromType9(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_union.mjs
function FromUnion4(types) {
  return types.reduce((result2, left) => {
    return [...result2, ...FromType9(left)];
  }, []);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/from_type.mjs
function FromType9(type) {
  return IsCyclic(type) ? FromCyclic2(type.$defs, type.$ref) : IsDependent(type) ? FromDependent2(type.if, type.then, type.else) : IsEnum(type) ? FromEnum(type.enum) : IsIntersect(type) ? FromIntersect2(type.allOf) : IsLiteral(type) ? FromLiteral4(type.const) : IsTemplateLiteral(type) ? FromTemplateLiteral2(type.pattern) : IsUnion(type) ? FromUnion4(type.anyOf) : [];
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/to_indexable_keys.mjs
function ToIndexableKeys(type) {
  const result2 = FromType9(type);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/this/expand_this.mjs
function FromTypes5(properties, types) {
  return types.map((type) => FromType10(properties, type));
}
function FromType10(properties, type) {
  return IsArray2(type) ? _Array_(FromType10(properties, type.items)) : IsConstructor2(type) ? Constructor(FromTypes5(properties, type.parameters), FromType10(properties, type.instanceType)) : IsFunction2(type) ? _Function_(FromTypes5(properties, type.parameters), FromType10(properties, type.returnType)) : IsTuple(type) ? Tuple(FromTypes5(properties, type.items)) : IsUnion(type) ? Union(FromTypes5(properties, type.anyOf)) : IsIntersect(type) ? Intersect(FromTypes5(properties, type.allOf)) : IsThis(type) ? _Object_(properties) : type;
}
function ExpandThis(properties, type) {
  const result2 = FromType10(properties, type);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexed/from_object.mjs
function IndexProperty(properties, key) {
  const selectedType = key in properties ? properties[key] : Never();
  const result2 = ExpandThis(properties, selectedType);
  return result2;
}
function IndexProperties(properties, keys) {
  return keys.reduce((result2, left) => {
    return [...result2, IndexProperty(properties, left)];
  }, []);
}
function FromIndexer(properties, indexer) {
  const keys = ToIndexableKeys(indexer);
  const variants = IndexProperties(properties, keys);
  const result2 = EvaluateUnion(variants);
  return result2;
}
var NumericKeyPattern = new RegExp(IntegerKey);
function NumericKeys(keys) {
  const result2 = keys.filter((key) => NumericKeyPattern.test(key));
  return result2;
}
function FromIndexerNumber(properties) {
  const keys = PropertyKeys(properties);
  const numericKeys = NumericKeys(keys);
  const variants = IndexProperties(properties, numericKeys);
  const result2 = EvaluateUnion(variants);
  return result2;
}
function FromObject3(properties, indexer) {
  const result2 = IsNumber2(indexer) ? FromIndexerNumber(properties) : FromIndexer(properties, indexer);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexed/array_indexer.mjs
function ConvertLiteral(value) {
  return Literal(ConvertToIntegerKey(value));
}
function ArrayIndexerTypes(types) {
  return types.map((type) => FormatArrayIndexer(type));
}
function FormatArrayIndexer(type) {
  return IsIntersect(type) ? Intersect(ArrayIndexerTypes(type.allOf)) : IsUnion(type) ? Union(ArrayIndexerTypes(type.anyOf)) : IsLiteral(type) ? ConvertLiteral(type.const) : type;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexed/from_tuple.mjs
function IndexElementsWithIndexer(types, indexer) {
  return types.reduceRight((result2, right, index) => {
    const check = Extends({}, Literal(index), indexer);
    return result_exports.IsExtendsTrueLike(check) ? [right, ...result2] : result2;
  }, []);
}
function FromTupleWithIndexer(types, indexer) {
  const formattedArrayIndexer = FormatArrayIndexer(indexer);
  const elements = IndexElementsWithIndexer(types, formattedArrayIndexer);
  return EvaluateUnionFast(elements);
}
function FromTupleWithoutIndexer(types) {
  return EvaluateUnionFast(types);
}
function FromTuple2(types, indexer) {
  return (
    // length (intrinsic)
    IsLiteral(indexer) && guard_exports.IsEqual(indexer.const, "length") ? Literal(types.length) : IsNumber2(indexer) || IsInteger2(indexer) ? FromTupleWithoutIndexer(types) : FromTupleWithIndexer(types, indexer)
  );
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexed/from_type.mjs
function FromType11(type, indexer) {
  return IsArray2(type) ? FromArray(type.items, indexer) : IsObject2(type) ? FromObject3(type.properties, indexer) : IsTuple(type) ? FromTuple2(type.items, indexer) : Never();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexed/instantiate.mjs
function NormalizeType(type) {
  const result2 = IsCyclic(type) || IsDependent(type) || IsIntersect(type) || IsUnion(type) ? CollapseToObject(type) : type;
  return result2;
}
function IndexAction(type, indexer, options) {
  const result2 = CanInstantiate([type, indexer]) ? memory_exports.Update(FromType11(NormalizeType(type), indexer), {}, options) : IndexDeferred(type, indexer, options);
  return result2;
}
function IndexInstantiate(context, state, type, indexer, options) {
  const instantiatedType = InstantiateType(context, state, type);
  const instantiatedIndexer = InstantiateType(context, state, indexer);
  return IndexAction(instantiatedType, instantiatedIndexer, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/instance_type.mjs
function InstanceTypeDeferred(type, options = {}) {
  return Deferred("InstanceType", [type], options);
}
function InstanceType(type, options = {}) {
  return InstanceTypeAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/instance_type/instantiate.mjs
function InstanceTypeOperation(type) {
  return IsConstructor2(type) ? type["instanceType"] : Never();
}
function InstanceTypeAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(InstanceTypeOperation(type), {}, options) : InstanceTypeDeferred(type, options);
  return result2;
}
function InstanceTypeInstantiate(context, state, type, options = {}) {
  const instantiatedType = InstantiateType(context, state, type);
  return InstanceTypeAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/keyof.mjs
function KeyOfDeferred(type, options = {}) {
  return Deferred("KeyOf", [type], options);
}
function KeyOf2(type, options = {}) {
  return KeyOfAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/from_any.mjs
function FromAny() {
  return Union([Number2(), String2(), Symbol2()]);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/from_array.mjs
function FromArray2(_type) {
  return Number2();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/from_object.mjs
function FromPropertyKeys(keys) {
  const result2 = keys.reduce((result3, left) => {
    return IsLiteralValue(left) ? [...result3, Literal(ConvertToIntegerKey(left))] : Unreachable();
  }, []);
  return result2;
}
function FromObject4(properties) {
  const propertyKeys = guard_exports.Keys(properties);
  const variants = FromPropertyKeys(propertyKeys);
  const result2 = EvaluateUnionFast(variants);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/from_record.mjs
function FromRecord2(type) {
  return RecordKey(type);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/from_tuple.mjs
function FromTuple3(types) {
  const result2 = types.map((_, index) => Literal(index));
  return EvaluateUnionFast(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/from_type.mjs
function FromType12(type) {
  return IsAny(type) ? FromAny() : IsArray2(type) ? FromArray2(type.items) : IsObject2(type) ? FromObject4(type.properties) : IsRecord(type) ? FromRecord2(type) : IsTuple(type) ? FromTuple3(type.items) : Never();
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/keyof/instantiate.mjs
function NormalizeType2(type) {
  const result2 = IsCyclic(type) || IsDependent(type) || IsIntersect(type) || IsUnion(type) ? CollapseToObject(type) : type;
  return result2;
}
function KeyOfAction(type, options) {
  return CanInstantiate([type]) ? memory_exports.Update(FromType12(NormalizeType2(type)), {}, options) : KeyOfDeferred(type, options);
}
function KeyOfInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return KeyOfAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/mapped.mjs
function MappedDeferred(identifier, type, as, property, options = {}) {
  return Deferred("Mapped", [identifier, type, as, property], options);
}
function Mapped(identifier, type, as, property, options = {}) {
  return MappedAction({}, State([], []), identifier, type, as, property, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/mapped/mapped_variants.mjs
function FromTemplateLiteral3(pattern) {
  const evaluated = EvaluateTemplateLiteral(pattern);
  const result2 = FromType13(evaluated);
  return result2;
}
function FromUnion5(types) {
  return types.reduce((result2, left) => {
    return [...result2, ...FromType13(left)];
  }, []);
}
function FromEnum2(values) {
  const evaluated = EvaluateEnum(values);
  const result2 = FromType13(evaluated);
  return result2;
}
function FromLiteral5(value) {
  const result2 = guard_exports.IsNumber(value) ? [Literal(`${value}`)] : [Literal(value)];
  return result2;
}
function FromType13(type) {
  const result2 = IsEnum(type) ? FromEnum2(type.enum) : IsLiteral(type) ? FromLiteral5(type.const) : IsTemplateLiteral(type) ? FromTemplateLiteral3(type.pattern) : IsUnion(type) ? FromUnion5(type.anyOf) : [type];
  return result2;
}
function MappedVariants(type) {
  const result2 = FromType13(type);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/mapped/mapped_operation.mjs
function CanonicalAs(instantiatedAs) {
  const result2 = IsTemplateLiteral(instantiatedAs) ? EvaluateTemplateLiteral(instantiatedAs.pattern) : instantiatedAs;
  return result2;
}
function MappedVariant(context, state, identifier, variant, as, property) {
  const variantContext = memory_exports.Assign(context, { [identifier["name"]]: variant });
  const instantiatedAs = InstantiateType(variantContext, state, as);
  const canonicalAs = CanonicalAs(instantiatedAs);
  const instantiatedProperty = InstantiateType(variantContext, state, property);
  return IsLiteralNumber(canonicalAs) || IsLiteralString(canonicalAs) ? { [canonicalAs.const]: instantiatedProperty } : {};
}
function MappedProperties(context, state, identifier, variants, as, property) {
  return variants.reduce((result2, left) => {
    return [...result2, MappedVariant(context, state, identifier, left, as, property)];
  }, []);
}
function MappedObjects(properties) {
  return properties.reduce((result2, left) => {
    return [...result2, _Object_(left)];
  }, []);
}
function MappedOperation(context, state, identifier, type, as, property) {
  const variants = MappedVariants(type);
  const mappedProperties = MappedProperties(context, state, identifier, variants, as, property);
  const mappedObjects = MappedObjects(mappedProperties);
  const result2 = EvaluateIntersect(mappedObjects);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/mapped/instantiate.mjs
function MappedAction(context, state, identifier, type, as, property, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(MappedOperation(context, state, identifier, type, as, property), {}, options) : MappedDeferred(identifier, type, as, property, options);
  return result2;
}
function MappedInstantiate(context, state, identifier, type, as, property, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return MappedAction(context, state, identifier, instantiatedType, as, property, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/module/instantiate.mjs
function InstantiateCyclics(context, declarations, cyclicKeys) {
  const declarationContext = memory_exports.Assign(context, declarations);
  const declarationKeys = guard_exports.Keys(declarations).filter((key) => cyclicKeys.includes(key));
  return declarationKeys.reduce((result2, key) => {
    return { ...result2, [key]: InstantiateCyclic(declarationContext, key, declarations[key]) };
  }, {});
}
function InstantiateNonCyclics(context, declarations, cyclicKeys) {
  const declarationContext = memory_exports.Assign(context, declarations);
  const declarationKeys = guard_exports.Keys(declarations).filter((key) => !cyclicKeys.includes(key));
  return declarationKeys.reduce((result2, key) => {
    return { ...result2, [key]: InstantiateType(declarationContext, State([], []), declarations[key]) };
  }, {});
}
function InstantiateModule(context, declarations, options) {
  const cyclicCandidates = CyclicCandidates(declarations);
  const instantiatedCyclics = InstantiateCyclics(context, declarations, cyclicCandidates);
  const instantiatedNonCyclics = InstantiateNonCyclics(context, declarations, cyclicCandidates);
  const instantiatedModule = { ...instantiatedCyclics, ...instantiatedNonCyclics };
  return memory_exports.Update(instantiatedModule, {}, options);
}
function ModuleInstantiate(context, _state, declarations, options) {
  const instantiatedModule = InstantiateModule(context, declarations, options);
  return instantiatedModule;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/non_nullable.mjs
function NonNullableDeferred(type, options = {}) {
  return Deferred("NonNullable", [type], options);
}
function NonNullable(type, options = {}) {
  return NonNullableAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/non_nullable/instantiate.mjs
function NonNullableOperation(type) {
  const excluded = Union([Null(), Undefined()]);
  return ExcludeAction(type, excluded, {});
}
function NonNullableAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(NonNullableOperation(type), {}, options) : NonNullableDeferred(type, options);
  return result2;
}
function NonNullableInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return NonNullableAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/omit.mjs
function OmitDeferred(type, indexer, options = {}) {
  return Deferred("Omit", [type, indexer], options);
}
function Omit(type, indexer_or_keys, options = {}) {
  const indexer = guard_exports.IsArray(indexer_or_keys) ? KeysToIndexer(indexer_or_keys) : indexer_or_keys;
  return OmitAction(type, indexer, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/indexable/to_indexable.mjs
function ToIndexable(type) {
  const collapsed = CollapseToObject(type);
  const result2 = IsObject2(collapsed) ? collapsed.properties : Unreachable();
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/omit/from_type.mjs
function FromKeys(properties, keys) {
  const result2 = guard_exports.Keys(properties).reduce((result3, key) => {
    return keys.includes(key) ? result3 : { ...result3, [key]: properties[key] };
  }, {});
  return result2;
}
function FromType14(type, indexer) {
  const indexable = ToIndexable(type);
  const indexableKeys = ToIndexableKeys(indexer);
  const omitted = FromKeys(indexable, indexableKeys);
  const result2 = _Object_(omitted);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/omit/instantiate.mjs
function OmitAction(type, indexer, options) {
  const result2 = CanInstantiate([type, indexer]) ? memory_exports.Update(FromType14(type, indexer), {}, options) : OmitDeferred(type, indexer, options);
  return result2;
}
function OmitInstantiate(context, state, type, indexer, options) {
  const instantiatedType = InstantiateType(context, state, type);
  const instantiatedIndexer = InstantiateType(context, state, indexer);
  return OmitAction(instantiatedType, instantiatedIndexer, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/parameters.mjs
function ParametersDeferred(type, options = {}) {
  return Deferred("Parameters", [type], options);
}
function Parameters(type, options = {}) {
  return ParametersAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/parameters/instantiate.mjs
function ParametersOperation(type) {
  const parameters = IsFunction2(type) ? type["parameters"] : [];
  const instantiatedParameters = InstantiateElements({}, State([], []), parameters);
  const result2 = Tuple(instantiatedParameters);
  return result2;
}
function ParametersAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(ParametersOperation(type), {}, options) : ParametersDeferred(type, options);
  return result2;
}
function ParametersInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return ParametersAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/partial.mjs
function PartialDeferred(type, options = {}) {
  return Deferred("Partial", [type], options);
}
function Partial(type, options = {}) {
  return PartialAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/from_cyclic.mjs
function FromCyclic3(defs, ref) {
  const target = CyclicTarget(defs, ref);
  const partial = FromType15(target);
  const result2 = Cyclic(memory_exports.Assign(defs, { [ref]: partial }), ref);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/from_dependent.mjs
function FromDependent3(if_, then_, else_) {
  const evaluated = EvaluateDependent(if_, then_, else_);
  const result2 = FromType15(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/from_intersect.mjs
function FromIntersect3(types) {
  const evaluated = EvaluateIntersect(types);
  const result2 = FromType15(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/from_union.mjs
function FromUnion6(types) {
  const result2 = types.map((type) => FromType15(type));
  return Union(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/from_object.mjs
function FromObject5(properties) {
  const mapped = guard_exports.Keys(properties).reduce((result3, left) => {
    return { ...result3, [left]: AddOptional(properties[left]) };
  }, {});
  const result2 = _Object_(mapped);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/from_type.mjs
function FromType15(type) {
  return IsCyclic(type) ? FromCyclic3(type.$defs, type.$ref) : IsDependent(type) ? FromDependent3(type.if, type.then, type.else) : IsIntersect(type) ? FromIntersect3(type.allOf) : IsUnion(type) ? FromUnion6(type.anyOf) : IsObject2(type) ? FromObject5(type.properties) : _Object_({});
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/partial/instantiate.mjs
function PartialAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType15(type), {}, options) : PartialDeferred(type, options);
  return result2;
}
function PartialInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return PartialAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/pick.mjs
function PickDeferred(type, indexer, options = {}) {
  return Deferred("Pick", [type, indexer], options);
}
function Pick(type, indexer_or_keys, options = {}) {
  const indexer = guard_exports.IsArray(indexer_or_keys) ? KeysToIndexer(indexer_or_keys) : indexer_or_keys;
  return PickAction(type, indexer, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/pick/from_type.mjs
function FromKeys2(properties, keys) {
  const result2 = guard_exports.Keys(properties).reduce((result3, key) => {
    return keys.includes(key) ? memory_exports.Assign(result3, { [key]: properties[key] }) : result3;
  }, {});
  return result2;
}
function FromType16(type, indexer) {
  const indexable = ToIndexable(type);
  const keys = ToIndexableKeys(indexer);
  const applied = FromKeys2(indexable, keys);
  const result2 = _Object_(applied);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/pick/instantiate.mjs
function PickAction(type, indexer, options) {
  const result2 = CanInstantiate([type, indexer]) ? memory_exports.Update(FromType16(type, indexer), {}, options) : PickDeferred(type, indexer, options);
  return result2;
}
function PickInstantiate(context, state, type, indexer, options) {
  const instantiatedType = InstantiateType(context, state, type);
  const instantiatedIndexer = InstantiateType(context, state, indexer);
  return PickAction(instantiatedType, instantiatedIndexer, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/readonly_object.mjs
function ReadonlyObjectDeferred(type, options = {}) {
  return Deferred("ReadonlyObject", [type], options);
}
function ReadonlyObject(type, options = {}) {
  return ReadonlyObjectAction(type, options);
}
var ReadonlyType = ReadonlyObject;

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_array.mjs
function FromArray3(type) {
  const result2 = AddImmutable(_Array_(type));
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_cyclic.mjs
function FromCyclic4(defs, ref) {
  const target = CyclicTarget(defs, ref);
  const partial = FromType17(target);
  const result2 = Cyclic(memory_exports.Assign(defs, { [ref]: partial }), ref);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_dependent.mjs
function FromDependent4(if_, then_, else_) {
  const evaluated = EvaluateDependent(if_, then_, else_);
  const result2 = FromType17(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_intersect.mjs
function FromIntersect4(types) {
  const evaluated = EvaluateIntersect(types);
  const result2 = FromType17(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_object.mjs
function FromObject6(properties) {
  const mapped = guard_exports.Keys(properties).reduce((result3, left) => {
    return { ...result3, [left]: AddReadonly(properties[left]) };
  }, {});
  const result2 = _Object_(mapped);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_tuple.mjs
function FromTuple4(types) {
  const result2 = AddImmutable(Tuple(types));
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_union.mjs
function FromUnion7(types) {
  const result2 = types.map((type) => FromType17(type));
  return Union(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/from_type.mjs
function FromType17(type) {
  return IsArray2(type) ? FromArray3(type.items) : IsCyclic(type) ? FromCyclic4(type.$defs, type.$ref) : IsDependent(type) ? FromDependent4(type.if, type.then, type.else) : IsIntersect(type) ? FromIntersect4(type.allOf) : IsObject2(type) ? FromObject6(type.properties) : IsTuple(type) ? FromTuple4(type.items) : IsUnion(type) ? FromUnion7(type.anyOf) : type;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/readonly_object/instantiate.mjs
function ReadonlyObjectAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType17(type), {}, options) : ReadonlyObjectDeferred(type);
  return result2;
}
function ReadonlyObjectInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return ReadonlyObjectAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/ref/instantiate.mjs
function RefInstantiate(context, state, type, ref) {
  return state.visited.includes(ref) ? type : ref in context ? InstantiateType(context, State(state["callstack"], [...state["visited"], ref]), context[ref]) : type;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/from_cyclic.mjs
function FromCyclic5(defs, ref) {
  const target = CyclicTarget(defs, ref);
  const partial = FromType18(target);
  const result2 = Cyclic(memory_exports.Assign(defs, { [ref]: partial }), ref);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/from_dependent.mjs
function FromDependent5(if_, then_, else_) {
  const evaluated = EvaluateDependent(if_, then_, else_);
  const result2 = FromType18(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/from_intersect.mjs
function FromIntersect5(types) {
  const evaluated = EvaluateIntersect(types);
  const result2 = FromType18(evaluated);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/from_union.mjs
function FromUnion8(types) {
  const result2 = types.map((type) => FromType18(type));
  return Union(result2);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/_remove_optional.mjs
function RemoveOptionalDeferred(type, options = {}) {
  return Deferred("RemoveOptional", [type], options);
}
function RemoveOptional(type, options = {}) {
  return RemoveOptionalAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/from_object.mjs
function FromObject7(properties) {
  const mapped = guard_exports.Keys(properties).reduce((result3, left) => {
    return { ...result3, [left]: RemoveOptional(properties[left]) };
  }, {});
  const result2 = _Object_(mapped);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/from_type.mjs
function FromType18(type) {
  return IsCyclic(type) ? FromCyclic5(type.$defs, type.$ref) : IsDependent(type) ? FromDependent5(type.if, type.then, type.else) : IsIntersect(type) ? FromIntersect5(type.allOf) : IsUnion(type) ? FromUnion8(type.anyOf) : IsObject2(type) ? FromObject7(type.properties) : _Object_({});
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/required.mjs
function RequiredDeferred(type, options = {}) {
  return Deferred("Required", [type], options);
}
function Required(type, options = {}) {
  return RequiredAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/required/instantiate.mjs
function RequiredAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(FromType18(type), {}, options) : RequiredDeferred(type, options);
  return result2;
}
function RequiredInstantiate(context, state, type, options) {
  const instaniatedType = InstantiateType(context, state, type);
  return RequiredAction(instaniatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/return_type.mjs
function ReturnTypeDeferred(type, options = {}) {
  return Deferred("ReturnType", [type], options);
}
function ReturnType(type, options = {}) {
  return ReturnTypeAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/return_type/instantiate.mjs
function ReturnTypeOperation(type) {
  return IsFunction2(type) ? type["returnType"] : Never();
}
function ReturnTypeAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(ReturnTypeOperation(type), {}, options) : ReturnTypeDeferred(type, options);
  return result2;
}
function ReturnTypeInstantiate(context, state, type, options = {}) {
  const instantiatedType = InstantiateType(context, state, type);
  return ReturnTypeAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/with.mjs
function WithDeferred(type, options) {
  return Deferred("With", [type, options], {});
}
function With2(type, options) {
  return WithAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/with/instantiate.mjs
function WithAction(type, options) {
  const result2 = CanInstantiate([type]) ? memory_exports.Update(type, {}, options) : WithDeferred(type, options);
  return result2;
}
function WithInstantiate(context, state, type, options) {
  const instaniatedType = InstantiateType(context, state, type);
  return WithAction(instaniatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/rest/spread.mjs
function SpreadElement(type) {
  const result2 = IsRest(type) ? IsTuple(type.items) ? RestSpread(type.items.items) : IsInfer(type.items) ? [type] : IsRef(type.items) ? [type] : [Never()] : [type];
  return result2;
}
function RestSpread(types) {
  const result2 = types.reduce((result3, left) => {
    return [...result3, ...SpreadElement(left)];
  }, []);
  return result2;
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/instantiate.mjs
function State(callstack, visited) {
  return { callstack, visited };
}
function CanInstantiate(types) {
  return guard_exports.ShiftLeft(types, (left, right) => IsRef(left) ? false : CanInstantiate(right), () => true);
}
function InstantiateProperties(context, state, properties) {
  return guard_exports.Keys(properties).reduce((result2, key) => {
    return { ...result2, [key]: InstantiateType(context, state, properties[key]) };
  }, {});
}
function InstantiateElements(context, state, types) {
  const elements = InstantiateTypes(context, state, types);
  const result2 = RestSpread(elements);
  return result2;
}
function InstantiateTypes(context, state, types) {
  return types.map((type) => InstantiateType(context, state, type));
}
function WithModifiers(type, instantiatedType) {
  const withOptional = IsOptional(type) ? AddOptionalAction(instantiatedType, {}) : instantiatedType;
  const withReadonly = IsReadonly(type) ? AddReadonlyAction(withOptional, {}) : withOptional;
  const withImmutable = IsImmutable(type) ? AddImmutableAction(withReadonly, {}) : withReadonly;
  return withImmutable;
}
function InstantiateDeferred(context, state, action, parameters, options) {
  return (
    // Modifiers
    guard_exports.IsEqual(action, "AddImmutable") ? AddImmutableInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "RemoveImmutable") ? RemoveImmutableInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "AddReadonly") ? AddReadonlyInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "RemoveReadonly") ? RemoveReadonlyInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "AddOptional") ? AddOptionalInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "RemoveOptional") ? RemoveOptionalInstantiate(context, state, parameters[0], options) : (
      // Actions
      guard_exports.IsEqual(action, "Capitalize") ? CapitalizeInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Conditional") ? ConditionalInstantiate(context, state, parameters[0], parameters[1], parameters[2], parameters[3], options) : guard_exports.IsEqual(action, "ConstructorParameters") ? ConstructorParametersInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Evaluate") ? EvaluateInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Exclude") ? ExcludeInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "Extract") ? ExtractInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "Index") ? IndexInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "InstanceType") ? InstanceTypeInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Interface") ? InterfaceInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "KeyOf") ? KeyOfInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Lowercase") ? LowercaseInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Mapped") ? MappedInstantiate(context, state, parameters[0], parameters[1], parameters[2], parameters[3], options) : guard_exports.IsEqual(action, "Module") ? ModuleInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "NonNullable") ? NonNullableInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Pick") ? PickInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "Parameters") ? ParametersInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Partial") ? PartialInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Omit") ? OmitInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "ReadonlyObject") ? ReadonlyObjectInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Record") ? RecordInstantiate(context, state, parameters[0], parameters[1], options) : guard_exports.IsEqual(action, "Required") ? RequiredInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "ReturnType") ? ReturnTypeInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "TemplateLiteral") ? TemplateLiteralInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Uncapitalize") ? UncapitalizeInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "Uppercase") ? UppercaseInstantiate(context, state, parameters[0], options) : guard_exports.IsEqual(action, "With") ? WithInstantiate(context, state, parameters[0], parameters[1]) : Deferred(action, parameters, options)
    )
  );
}
function InstantiateImmediate(context, state, type) {
  const instantiatedType = IsRef(type) ? RefInstantiate(context, state, type, type.$ref) : IsArray2(type) ? _Array_(InstantiateType(context, state, type.items), ArrayOptions(type)) : IsCall(type) ? CallInstantiate(context, state, type.target, type.arguments) : IsConstructor2(type) ? Constructor(InstantiateTypes(context, state, type.parameters), InstantiateType(context, state, type.instanceType), ConstructorOptions(type)) : IsFunction2(type) ? _Function_(InstantiateTypes(context, state, type.parameters), InstantiateType(context, state, type.returnType), FunctionOptions(type)) : IsDependent(type) ? Dependent(InstantiateType(context, state, type.if), InstantiateType(context, state, type.then), InstantiateType(context, state, type.else), DependentOptions(type)) : IsIntersect(type) ? Intersect(InstantiateTypes(context, state, type.allOf), IntersectOptions(type)) : IsObject2(type) ? _Object_(InstantiateProperties(context, state, type.properties), ObjectOptions(type)) : IsRecord(type) ? RecordFromPattern(RecordPattern(type), InstantiateType(context, state, RecordValue(type))) : IsRest(type) ? Rest(InstantiateType(context, state, type.items)) : IsTuple(type) ? Tuple(InstantiateElements(context, state, type.items), TupleOptions(type)) : IsUnion(type) ? Union(InstantiateTypes(context, state, type.anyOf), UnionOptions(type)) : type;
  const withModifiers = WithModifiers(type, instantiatedType);
  return withModifiers;
}
function InstantiateType(context, state, type) {
  const result2 = IsDeferred(type) ? InstantiateDeferred(context, state, type.action, type.parameters, type.options) : InstantiateImmediate(context, state, type);
  return result2;
}
function Instantiate(context, type) {
  return InstantiateType(context, State([], []), type);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/engine/immutable/instantiate_add.mjs
function AddImmutableAction(type, options) {
  const result2 = memory_exports.Update(type, { "~immutable": true }, options);
  return result2;
}
function AddImmutableInstantiate(context, state, type, options) {
  const instantiatedType = InstantiateType(context, state, type);
  return AddImmutableAction(instantiatedType, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/_add_immutable.mjs
function AddImmutableDeferred(type, options = {}) {
  return Deferred("AddImmutable", [type], options);
}
function AddImmutable(type, options = {}) {
  return AddImmutableAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/_remove_readonly.mjs
function RemoveReadonlyDeferred(type, options = {}) {
  return Deferred("RemoveReadonly", [type], options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/evaluate.mjs
function EvaluateDeferred(type, options = {}) {
  return Deferred("Evaluate", [type], options);
}
function Evaluate(type, options = {}) {
  return EvaluateAction(type, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/action/module.mjs
function ModuleDeferred(declarations, options = {}) {
  return Deferred("Module", [declarations], options);
}
function Module2(declarations, options = {}) {
  return ModuleInstantiate({}, State([], []), declarations, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/type/script/script.mjs
function Script2(...args) {
  const [context, input, options] = arguments_exports.Match(args, {
    2: (script, options2) => guard_exports.IsString(script) ? [{}, script, options2] : [script, options2, {}],
    3: (context2, script, options2) => [context2, script, options2],
    1: (script) => [{}, script, {}]
  });
  const result2 = Script(input);
  const parsed = guard_exports.IsArray(result2) && guard_exports.IsEqual(result2.length, 2) ? InstantiateType(context, State([], []), result2[0]) : Never();
  return memory_exports.Update(parsed, {}, options);
}

// ../../node_modules/.pnpm/typebox@1.4.3/node_modules/typebox/build/typebox.mjs
var typebox_exports = {};
__export(typebox_exports, {
  Any: () => Any,
  Array: () => _Array_,
  BigInt: () => BigInt2,
  Boolean: () => Boolean2,
  Call: () => Call,
  Capitalize: () => Capitalize,
  Codec: () => Codec,
  Conditional: () => Conditional,
  Constructor: () => Constructor,
  ConstructorParameters: () => ConstructorParameters,
  Cyclic: () => Cyclic,
  Decode: () => Decode,
  DecodeBuilder: () => DecodeBuilder,
  Dependent: () => Dependent,
  Encode: () => Encode,
  EncodeBuilder: () => EncodeBuilder,
  Enum: () => Enum,
  Evaluate: () => Evaluate,
  Exclude: () => Exclude,
  Extends: () => Extends,
  ExtendsResult: () => result_exports,
  Extract: () => Extract,
  Function: () => _Function_,
  Generic: () => Generic,
  Identifier: () => Identifier,
  Immutable: () => Immutable,
  Index: () => Index,
  Infer: () => Infer,
  InstanceType: () => InstanceType,
  Instantiate: () => Instantiate,
  Integer: () => Integer,
  Interface: () => Interface,
  Intersect: () => Intersect,
  IsAny: () => IsAny,
  IsArray: () => IsArray2,
  IsBigInt: () => IsBigInt2,
  IsBoolean: () => IsBoolean2,
  IsCall: () => IsCall,
  IsCodec: () => IsCodec,
  IsConstructor: () => IsConstructor2,
  IsCyclic: () => IsCyclic,
  IsDependent: () => IsDependent,
  IsEnum: () => IsEnum,
  IsEnumValue: () => IsEnumValue,
  IsFunction: () => IsFunction2,
  IsGeneric: () => IsGeneric,
  IsIdentifier: () => IsIdentifier,
  IsImmutable: () => IsImmutable,
  IsInfer: () => IsInfer,
  IsInteger: () => IsInteger2,
  IsIntersect: () => IsIntersect,
  IsKind: () => IsKind,
  IsLiteral: () => IsLiteral,
  IsNever: () => IsNever,
  IsNull: () => IsNull2,
  IsNumber: () => IsNumber2,
  IsObject: () => IsObject2,
  IsOptional: () => IsOptional,
  IsParameter: () => IsParameter,
  IsReadonly: () => IsReadonly,
  IsRecord: () => IsRecord,
  IsRef: () => IsRef,
  IsRefine: () => IsRefine,
  IsRest: () => IsRest,
  IsSchema: () => IsSchema,
  IsString: () => IsString2,
  IsSymbol: () => IsSymbol2,
  IsTemplateLiteral: () => IsTemplateLiteral,
  IsThis: () => IsThis,
  IsTuple: () => IsTuple,
  IsUndefined: () => IsUndefined2,
  IsUnion: () => IsUnion,
  IsUnknown: () => IsUnknown,
  IsUnsafe: () => IsUnsafe,
  IsVoid: () => IsVoid,
  KeyOf: () => KeyOf2,
  Literal: () => Literal,
  Lowercase: () => Lowercase,
  Mapped: () => Mapped,
  Module: () => Module2,
  Never: () => Never,
  NonNullable: () => NonNullable,
  Null: () => Null,
  Number: () => Number2,
  Object: () => _Object_,
  Omit: () => Omit,
  Optional: () => Optional,
  Parameter: () => Parameter,
  Parameters: () => Parameters,
  Partial: () => Partial,
  Pick: () => Pick,
  Readonly: () => Readonly,
  ReadonlyObject: () => ReadonlyObject,
  ReadonlyType: () => ReadonlyType,
  Record: () => Record,
  RecordKey: () => RecordKey,
  RecordPattern: () => RecordPattern,
  RecordValue: () => RecordValue,
  Ref: () => Ref,
  Refine: () => Refine,
  Required: () => Required,
  Rest: () => Rest,
  ReturnType: () => ReturnType,
  Script: () => Script2,
  String: () => String2,
  Symbol: () => Symbol2,
  TemplateLiteral: () => TemplateLiteral2,
  This: () => This,
  Tuple: () => Tuple,
  Uncapitalize: () => Uncapitalize,
  Undefined: () => Undefined,
  Union: () => Union,
  Unknown: () => Unknown,
  Unsafe: () => Unsafe,
  Uppercase: () => Uppercase,
  Void: () => Void,
  With: () => With2
});

// af-extension.ts
var INTERNAL_URL = process.env.AF_INTERNAL_URL ?? "http://127.0.0.1:8901/internal";
var TOKEN = process.env.AF_EXECUTION_TOKEN ?? "";
var ALLOWED = (process.env.AF_ALLOWED_TOOLS ?? "").split(",").map((s) => s.trim()).filter(Boolean);
var TARGET_OUTPUT_TOKENS = Number(process.env.AF_TARGET_OUTPUT_TOKENS ?? 0) || 8192;
var MIN_OUTPUT_TOKENS = Number(process.env.AF_MIN_OUTPUT_TOKENS ?? 0) || 2048;
var CONTEXT_WINDOW = Number(process.env.AF_CONTEXT_WINDOW ?? 0) || 0;
var SAFETY_MARGIN_TOKENS = Number(process.env.AF_SAFETY_MARGIN_TOKENS ?? 0) || 4096;
var KEEP_RECENT_TOKENS = Number(process.env.AF_KEEP_RECENT_TOKENS ?? 0) || 2e4;
function postJson(path, body, timeoutMs = 2 * 60 * 60 * 1e3) {
  const url = new URL(`${INTERNAL_URL}${path}`);
  const payload = Buffer.from(JSON.stringify(body ?? {}), "utf8");
  return new Promise((resolve, reject) => {
    const req = import_node_http.default.request({
      hostname: url.hostname,
      port: url.port,
      path: `${url.pathname}${url.search}`,
      method: "POST",
      headers: {
        "content-type": "application/json",
        "content-length": payload.length,
        "x-af-execution-token": TOKEN
      },
      timeout: timeoutMs
    }, (res) => {
      const chunks = [];
      res.on("data", (c) => chunks.push(Buffer.from(c)));
      res.on("end", () => {
        const text = Buffer.concat(chunks).toString("utf8");
        let parsed;
        try {
          parsed = text ? JSON.parse(text) : {};
        } catch {
          reject(new Error(`AF returned non-JSON (${res.statusCode}): ${text.slice(0, 300)}`));
          return;
        }
        if ((res.statusCode ?? 500) >= 400 || parsed.ok === false) {
          const err = new Error(`AF ${parsed.code ?? res.statusCode}: ${parsed.message ?? "request failed"}`);
          err.code = parsed.code;
          err.details = parsed.details;
          reject(err);
          return;
        }
        resolve(parsed);
      });
    });
    req.on("timeout", () => req.destroy(new Error("AF request timed out")));
    req.on("error", reject);
    req.write(payload);
    req.end();
  });
}
function result(value) {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return { content: [{ type: "text", text }], details: { value } };
}
function estimateTokens(value) {
  try {
    const text = typeof value === "string" ? value : JSON.stringify(value ?? "");
    let nonAscii = 0;
    for (let i = 0; i < text.length; i += 1) {
      if (text.charCodeAt(i) > 127) nonAscii += 1;
    }
    const ascii = text.length - nonAscii;
    return Math.ceil(nonAscii / 1.6 + ascii / 3.5);
  } catch {
    return 0;
  }
}
function estimateInputTokens(payload, usageTokens) {
  const payloadParts = [
    payload?.instructions,
    payload?.system,
    payload?.input,
    payload?.messages,
    payload?.tools
  ].filter((part) => part !== void 0 && part !== null);
  const fromPayload = payloadParts.reduce((sum, part) => sum + estimateTokens(part), 0);
  return Math.max(fromPayload, usageTokens ?? 0);
}
function sentMaxTokens(payload) {
  const direct = [
    payload?.max_output_tokens,
    payload?.max_completion_tokens,
    payload?.max_tokens,
    payload?.maxOutputTokens,
    payload?.generationConfig?.maxOutputTokens,
    payload?.inferenceConfig?.maxTokens,
    payload?.options?.max_tokens
  ].find((value) => typeof value === "number" && Number.isFinite(value));
  return typeof direct === "number" ? direct : 0;
}
function budgetFor(inputTokens, window) {
  const margin = Math.max(SAFETY_MARGIN_TOKENS, Math.ceil(inputTokens * 0.15));
  const room = window - inputTokens - margin;
  return { margin, room };
}
function firstKeptEntryId(ctx, keepRecentTokens) {
  try {
    const branch = ctx?.sessionManager?.getBranch?.() ?? [];
    if (!Array.isArray(branch) || branch.length === 0) return null;
    let accumulated = 0;
    let earliest = branch.length - 1;
    for (let i = branch.length - 1; i >= 0; i -= 1) {
      accumulated += estimateTokens(branch[i]);
      earliest = i;
      if (accumulated >= keepRecentTokens) break;
    }
    const isCutPoint = (entry) => {
      if (!entry) return false;
      if (entry.type === "message") {
        const role = entry.message?.role;
        return role === "user" || role === "assistant";
      }
      return ["custom_message", "branch_summary", "compaction"].includes(entry.type);
    };
    for (let i = earliest; i < branch.length; i += 1) {
      if (isCutPoint(branch[i]) && typeof branch[i].id === "string") return branch[i].id;
    }
    for (let i = branch.length - 1; i >= 0; i -= 1) {
      if (isCutPoint(branch[i]) && typeof branch[i].id === "string") return branch[i].id;
    }
    return null;
  } catch {
    return null;
  }
}
var Empty = typebox_exports.Object({});
var ClaimSchema = typebox_exports.Object({
  metric: typebox_exports.String(),
  value: typebox_exports.Number(),
  unit: typebox_exports.Optional(typebox_exports.String()),
  entity: typebox_exports.Optional(typebox_exports.String()),
  period: typebox_exports.Optional(typebox_exports.String({ description: "\u5206\u6790\u671F\u95F4\uFF1Bv2 \u516C\u5F0F\u540C\u65F6\u8981\u6C42 sourcePeriod \u6307\u660E\u4E8B\u5B9E\u5B9E\u9645\u671F\u95F4" })),
  sourcePeriod: typebox_exports.Optional(typebox_exports.String({ description: "\u771F\u5B9E\u6765\u6E90\u671F\u95F4\uFF0CYYYY / YYYY-H1 / YYYY-Q1\uFF1B\u671F\u521D\u4F59\u989D\u4E3A\u5BF9\u5E94\u671F\u521D\u65E5\u671F YYYY-MM-DD\uFF0C\u4E0D\u5F97\u6539\u5199\u6210\u5206\u6790\u671F\u95F4" })),
  unitEvidence: typebox_exports.Optional(typebox_exports.Object({ evidenceId: typebox_exports.String(), quote: typebox_exports.Optional(typebox_exports.String()) }, { description: "\u6570\u503C\u884C\u672A\u5E26\u5355\u4F4D\u65F6\uFF0C\u5F15\u7528\u540C\u4E00\u539F\u6587\u5FEB\u7167\u7684\u8868\u5934 evidenceId\uFF0C\u670D\u52A1\u7AEF\u8BFB\u53D6\u5B8C\u6574\u539F\u6587\u6821\u9A8C\u500D\u7387\uFF1B\u53EF\u7701\u7565 quote\uFF0C\u82E5\u63D0\u4F9B\u5FC5\u987B\u662F\u8BE5\u8BC1\u636E\u7684\u771F\u5B9E\u8FDE\u7EED\u6458\u5F55\uFF0C\u4E0D\u80FD\u6539\u5199\u5355\u4F4D" })),
  scope: typebox_exports.Optional(typebox_exports.String()),
  evidenceId: typebox_exports.String(),
  quote: typebox_exports.Optional(typebox_exports.String())
});
var CalculationClaimSchema = typebox_exports.Object({
  ...ClaimSchema.properties,
  unit: typebox_exports.String(),
  entity: typebox_exports.String(),
  period: typebox_exports.String({ description: "\u5206\u6790\u671F\u95F4\uFF1Bv2 \u516C\u5F0F\u8FD8\u987B\u63D0\u4F9B sourcePeriod \u6307\u660E\u4E8B\u5B9E\u5B9E\u9645\u671F\u95F4" }),
  scope: typebox_exports.String({ description: "\u771F\u5B9E\u7EDF\u8BA1\u53E3\u5F84\uFF1B\u5206\u90E8\u6570\u636E\u4F7F\u7528 \u5206\u90E8:\u5B9E\u9645\u5206\u90E8\u540D\u79F0" })
});
var Loosely = typebox_exports.Object({}, { additionalProperties: true });
function afExtension(pi) {
  let stopped = false;
  let timer;
  const renew = async () => {
    let delay = 3e4;
    try {
      const response = await postJson("/credentials/renew", {}, 15e3);
      TOKEN = response.result.token;
      delay = Math.max(1e3, response.result.ttlSeconds * 1e3 / 3);
    } catch {
    }
    if (stopped) return;
    timer = setTimeout(() => void renew(), delay);
    timer.unref();
  };
  void renew();
  pi.on("session_shutdown", () => {
    stopped = true;
    if (timer) clearTimeout(timer);
  });
  const observe = (path, body, timeoutMs = 1e4) => postJson(path, body, timeoutMs).catch(() => void 0);
  let requestSeq = 0;
  let boundaryCompactions = 0;
  let squeezedSinceLastTurn = false;
  const compactionInfo = (event) => ({
    reason: event?.reason ?? "",
    willRetry: Boolean(event?.willRetry),
    fromExtension: Boolean(event?.fromExtension),
    aborted: Boolean(event?.aborted),
    errorMessage: event?.errorMessage ?? void 0,
    tokensBefore: event?.preparation?.tokensBefore ?? event?.compactionEntry?.tokensBefore ?? void 0,
    estimatedTokensAfter: event?.result?.estimatedTokensAfter ?? void 0,
    usage: event?.usage ?? event?.result?.usage ?? void 0
  });
  const afSummary = async (info) => {
    const response = await postJson("/compaction/summary", info, 2e4);
    return String(response?.result?.summary ?? "").trim();
  };
  pi.on("before_provider_request", async (event, ctx) => {
    try {
      const payload = event?.payload ?? {};
      const usage = typeof ctx?.getContextUsage === "function" ? ctx.getContextUsage() : void 0;
      const window = CONTEXT_WINDOW || usage?.contextWindow || 0;
      const input = estimateInputTokens(payload, usage?.tokens ?? null);
      const sent = sentMaxTokens(payload);
      const target = TARGET_OUTPUT_TOKENS;
      const { margin } = budgetFor(input, window || target + input + SAFETY_MARGIN_TOKENS);
      const squeezed = sent > 0 && sent < Math.min(MIN_OUTPUT_TOKENS, target);
      if (squeezed) squeezedSinceLastTurn = true;
      requestSeq += 1;
      await observe("/observations/request", {
        requestSeq,
        provider: ctx?.model?.provider ?? payload?.model ?? void 0,
        model: ctx?.model?.id ?? payload?.model ?? void 0,
        api: ctx?.model?.api ?? void 0,
        contextWindow: window,
        configuredMaxTokens: ctx?.model?.maxTokens ?? target,
        targetOutputTokens: target,
        sentMaxTokens: sent,
        inputEstimate: input,
        safetyMargin: margin,
        clamped: squeezed,
        reason: squeezed ? `\u8F93\u51FA\u9884\u7B97\u88AB\u538B\u7F29\u5230 ${sent} token\uFF08\u76EE\u6807 ${target}\uFF09` : void 0
      }, 2e3);
    } catch {
    }
    return void 0;
  });
  pi.on("session_before_compact", async (event) => {
    const info = compactionInfo(event);
    await observe("/compaction/begin", info);
    try {
      const summary = await afSummary(info);
      if (summary) {
        return {
          compaction: {
            summary,
            firstKeptEntryId: event?.preparation?.firstKeptEntryId,
            tokensBefore: event?.preparation?.tokensBefore
          }
        };
      }
    } catch {
    }
    return void 0;
  });
  pi.on("session_compact", (event) => {
    boundaryCompactions = 0;
    void observe("/compaction/complete", compactionInfo(event));
  });
  pi.on("session_compact_failed", (event) => {
    void observe("/compaction/failed", compactionInfo(event));
  });
  pi.on("turn_end", async (event, ctx) => {
    try {
      const message = event?.message;
      const stop = message?.stopReason;
      if (stop === "aborted" || stop === "error") return;
      const usage = typeof ctx?.getContextUsage === "function" ? ctx.getContextUsage() : void 0;
      const window = usage?.contextWindow || CONTEXT_WINDOW;
      if (!window || !usage?.tokens) {
        squeezedSinceLastTurn = false;
        return;
      }
      const input = usage.tokens;
      const target = TARGET_OUTPUT_TOKENS;
      const { margin, room } = budgetFor(input, window);
      const squeeze = squeezedSinceLastTurn;
      squeezedSinceLastTurn = false;
      const nextRequestSqueezed = room < MIN_OUTPUT_TOKENS;
      const budgetPressure = squeeze || stop !== "length" && nextRequestSqueezed;
      if (!budgetPressure) return;
      if (boundaryCompactions >= 3) {
        void observe("/recovery/budget-guard", {
          blocked: true,
          inputEstimate: input,
          contextWindow: window,
          room,
          margin,
          targetOutputTokens: target,
          attempts: boundaryCompactions,
          reason: "\u8FB9\u754C\u538B\u7F29\u8FDE\u7EED\u6267\u884C\u540E\u4ECD\u65E0\u6CD5\u4E3A\u8F93\u51FA\u9884\u7B97\u817E\u51FA\u7A7A\u95F4"
        });
        return;
      }
      const info = {
        reason: "budget_guard",
        willRetry: true,
        tokensBefore: input,
        inputEstimate: input,
        contextWindow: window,
        room,
        margin,
        targetOutputTokens: target,
        stopReason: stop,
        squeezed: squeeze
      };
      let summary = "";
      try {
        summary = await afSummary(info);
      } catch {
        return;
      }
      if (!summary) return;
      boundaryCompactions += 1;
      void observe("/recovery/budget-guard", { ...info, attempts: boundaryCompactions });
      const kept = firstKeptEntryId(ctx, KEEP_RECENT_TOKENS);
      return {
        entries: [
          ...event?.entries ?? [],
          { type: "compaction", summary, firstKeptEntryId: kept },
          {
            type: "custom_message",
            customType: "af-budget-recovery",
            display: false,
            content: "\u3010AF \u4E0A\u4E0B\u6587\u9884\u7B97\u6062\u590D\u3011\u4E0A\u9762\u7684\u68C0\u67E5\u70B9\u6458\u8981\u7531 AF \u4F9D\u636E\u6301\u4E45\u5316\u4EFB\u52A1\u72B6\u6001\u751F\u6210\uFF0C\u8F83\u65E9\u7684\u5DE5\u5177\u7ED3\u679C\u5DF2\u79FB\u51FA\u4E0A\u4E0B\u6587\u3002\u8BF7\u4ECE\u68C0\u67E5\u70B9\u91CC\u7684\u201C\u4E0B\u4E00\u6B65\u201D\u7EE7\u7EED\uFF1A\u5148\u6267\u884C\u4E0B\u4E00\u9879\u5FC5\u8981\u5DE5\u5177\u8C03\u7528\uFF0C\u518D\u7528 af_context_read \u6309\u9700\u8BFB\u53D6\u7ED3\u8BBA\u3001\u6750\u6599\u5B9A\u4F4D\u4E0E\u62A5\u544A\u8349\u7A3F\uFF0C\u4E0D\u8981\u91CD\u505A\u5DF2\u9A8C\u6536\u5DE5\u4F5C\uFF0C\u4E0D\u8981\u91CD\u590D\u5DF2\u6210\u529F\u7684\u5DE5\u5177\u8C03\u7528\u3002"
          }
        ],
        continue: true
      };
    } catch {
      return;
    }
  });
  const define = (name, description, parameters, callName = name) => {
    pi.registerTool({
      name,
      label: name,
      description,
      parameters,
      async execute(toolCallId, params) {
        if (ALLOWED.length > 0 && !ALLOWED.includes(name)) throw new Error(`tool ${name} is not enabled`);
        try {
          const args = name === "af_plan" ? { ...params, workProtocol: "scoped-v1" } : params ?? {};
          const response = await postJson(`/tools/${callName}`, { toolCallId, args });
          return result(response.result);
        } catch (error) {
          if (error?.details && error?.code === "REPORT_VALIDATION_FAILED") {
            return { ...result({ code: error.code, message: error.message, ...error.details }), isError: true };
          }
          throw error;
        }
      }
    });
  };
  define("af_plan", "\u4E3B Agent \u6309\u7528\u6237\u95EE\u9898\u62C6\u89E3\u5DE5\u4F5C\uFF0C\u4E0D\u6309\u5B8C\u6574\u9886\u57DF\u6A21\u677F\u6269\u5C55\u8303\u56F4\u3002\u5C40\u90E8\u95EE\u7B54\u7528 focused \u4E0E\u95EE\u9898\u4E13\u5C5E standards\uFF0C\u901A\u5E38\u4E0D\u586B moduleId\uFF1B\u4ECD\u4F7F\u7528\u76F8\u5173\u9886\u57DF\u77E5\u8BC6\u3001\u516C\u5F0F\u548C\u8BC1\u636E\u6821\u9A8C\u3002\u4EC5\u7528\u6237\u8981\u6C42\u5B8C\u6574\u6A21\u5757\u8BC4\u4EF7\u65F6\u624D\u7528 moduleId \u5F15\u5165\u6574\u5957\u6807\u51C6\u3002\u4E0D\u80FD\u4E3A\u4EA4\u4ED8\u5F62\u5F0F\u9519\u8BEF\u6269\u5C55\u4EFB\u52A1\uFF0C\u4E5F\u4E0D\u80FD\u4E3A\u5C40\u90E8\u4FEE\u8BA2\u91CD\u89C4\u5212\u5DF2\u9A8C\u6536\u8282\u70B9\u3002\u5C40\u90E8\u9700\u6C42\u53D8\u66F4\u540E\u53EF\u53EA\u63D0\u4EA4\u53D7\u5F71\u54CD\u8282\u70B9\u7684\u5B9A\u4E49\uFF08\u6216\u5BF9\u672A\u53D7\u5F71\u54CD\u8282\u70B9\u8BBE keepExisting=true\uFF09\uFF0C\u670D\u52A1\u7AEF\u81EA\u52A8\u4FDD\u7559\u672A\u53D7\u5F71\u54CD\u8282\u70B9\u7684\u5951\u7EA6\u4E0E\u5B8C\u6210\u72B6\u6001\u3002\u6BCF\u4E2A\u8282\u70B9\u59D4\u6D3E\u4E13\u4E1A\u6216\u515C\u5E95\u89D2\u8272\uFF0C\u4E3B Agent \u9A8C\u6536\u3002", typebox_exports.Object({
    deliveryScope: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("full"), typebox_exports.Literal("focused")], { description: "\u9ED8\u8BA4 full\uFF1A\u5B8C\u6574\u6784\u5EFA\u7684\u6A21\u5757\u5168\u90E8\u843D\u5B9E\uFF1B\u5C40\u90E8\u95EE\u7B54/\u8BA1\u7B97\u9009\u62E9 focused\uFF0C\u4E0D\u80FD\u636E\u6B64\u7F29\u51CF\u5DF2\u627F\u8BFA\u62A5\u544A" })),
    scopeReason: typebox_exports.Optional(typebox_exports.String({ description: "focused \u5FC5\u586B\uFF1A\u672C\u6B21\u7528\u6237\u76EE\u6807\u53CA\u9650\u5B9A\u8303\u56F4\uFF0C\u5199\u5165\u4EFB\u52A1\u5951\u7EA6" })),
    nodes: typebox_exports.Array(typebox_exports.Object({
      nodeId: typebox_exports.String(),
      keepExisting: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u5C40\u90E8\u9700\u6C42\u53D8\u66F4\u540E\u4FDD\u7559\u8BE5\u672A\u53D7\u5F71\u54CD\u8282\u70B9\u7684\u73B0\u6709\u5951\u7EA6\u4E0E\u5B8C\u6210\u72B6\u6001\uFF1B\u8BBE\u4E3A true \u65F6\u65E0\u9700\u91CD\u590D\u586B\u5199\u5176\u4ED6\u5B57\u6BB5" })),
      title: typebox_exports.Optional(typebox_exports.String()),
      assignee: typebox_exports.Optional(typebox_exports.String()),
      deps: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
      moduleId: typebox_exports.Optional(typebox_exports.String({ description: "\u5F53\u524D\u6709\u6548\u6784\u5EFA\u4E2D\u7684\u6A21\u5757\uFF1B\u81EA\u52A8\u7ED1\u5B9A\u8BE5\u6A21\u5757\u7684\u51BB\u7ED3\u6807\u51C6\u5E76\u6821\u9A8C\u5141\u8BB8\u89D2\u8272" })),
      mode: typebox_exports.Optional(typebox_exports.Literal("delegate")),
      decisionReason: typebox_exports.Optional(typebox_exports.String({ minLength: 1, description: "\u4E3A\u4F55\u7531\u8BE5\u8D1F\u8D23\u4EBA\u627F\u62C5\uFF1A\u89D2\u8272\u804C\u8D23\u4E0E\u9002\u7528\u65F6\u673A\u3001\u6743\u9650\u3001\u4F9D\u8D56\uFF1B\u4E0D\u8981\u53EA\u5199\u201C\u4EFB\u52A1\u590D\u6742\u201D" })),
      ownerBasis: typebox_exports.Optional(typebox_exports.Literal("specialist", { description: "\u4E13\u4E1A\u6216\u515C\u5E95\u89D2\u8272\u6267\u884C\uFF0C\u4E3B Agent \u9A8C\u6536" })),
      candidateRoles: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
        role: typebox_exports.String({ description: "\u573A\u666F\u4E2D\u5DF2\u542F\u7528\u7684\u4E13\u4E1A\u89D2\u8272 ID" }),
        fit: typebox_exports.Optional(typebox_exports.String({ description: "fit|partial|none\uFF1A\u4E0E\u672C\u6B21\u4EFB\u52A1\u7684\u804C\u80FD\u5339\u914D\u7A0B\u5EA6" })),
        note: typebox_exports.Optional(typebox_exports.String({ description: "\u9009\u62E9\u6216\u6392\u9664\u4F9D\u636E\uFF1B\u515C\u5E95\u9009\u62E9\u987B\u8BF4\u660E\u4E13\u5C5E\u89D2\u8272\u4E3A\u4F55\u4E0D\u5339\u914D" }))
      }), { description: "\u5019\u9009\u4E13\u4E1A\u89D2\u8272\u4E0E\u9009\u62E9\u4F9D\u636E\uFF1B\u65E0\u5339\u914D\u6A21\u5757\u7684\u515C\u5E95\u59D4\u6D3E\u5FC5\u586B" })),
      scope: typebox_exports.Optional(typebox_exports.String({ description: "\u505A\u4EC0\u4E48\uFF1A\u8303\u56F4\u3001\u5FC5\u7B54\u95EE\u9898\u4E0E\u4EA4\u4ED8\u5185\u5BB9" })),
      inputs: typebox_exports.Optional(typebox_exports.Record(typebox_exports.String(), typebox_exports.Any(), { description: "\u7528\u4EC0\u4E48\u8F93\u5165\uFF1A\u6750\u6599\u8303\u56F4\u3001\u4E3B\u4F53\u3001\u671F\u95F4\u3001\u53E3\u5F84\u4E0E\u5171\u4EAB\u6570\u636E" })),
      expectedOutput: typebox_exports.Optional(typebox_exports.String({ description: "\u7ED3\u679C\u5F62\u5F0F\u4E0E\u4EA4\u4ED8\u4F4D\u7F6E\uFF1B\u4EC5\u6587\u6863\u4EFB\u52A1\u8981\u6C42\u7AE0\u8282" })),
      deliveryRequired: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u5F53\u524D\u4EA4\u4ED8\u662F\u5426\u5FC5\u987B\u91C7\u7528\u8BE5\u8282\u70B9\u7ED3\u679C\uFF1B\u9ED8\u8BA4 true\uFF0C\u7B54\u6848\u3001\u8BA1\u7B97\u548C\u6587\u6863\u5747\u9002\u7528\u3002focused \u95EE\u7B54\u7684\u4E13\u4E1A\u7ED3\u679C\u4FDD\u6301 true\uFF1B\u4EC5\u4E0D\u627F\u62C5\u7528\u6237\u9A8C\u6536\u76EE\u6807\u7684\u5185\u90E8\u534F\u8C03\u6B65\u9AA4\u53EF false" })),
      standards: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
        id: typebox_exports.String({ description: "\u4E0D\u5F97\u4F7F\u7528\u5F53\u524D\u51BB\u7ED3\u9886\u57DF\u7684\u5DF2\u6709\u6807\u51C6 ID\uFF1B\u9886\u57DF\u6807\u51C6\u53EA\u80FD\u901A\u8FC7 moduleId \u5F15\u7528" }),
        requirement: typebox_exports.String(),
        detail: typebox_exports.Optional(typebox_exports.String()),
        required: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u9ED8\u8BA4\u5FC5\u9700\uFF1B\u4E0D\u80FD\u628A\u5DF2\u51BB\u7ED3\u7684\u9886\u57DF\u6807\u51C6\u6539\u6210\u53EF\u9009" })),
        source: typebox_exports.Optional(typebox_exports.String()),
        metrics: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u4EC5\u81EA\u5B9A\u4E49\u6807\u51C6\u7684\u53EF\u9009\u6307\u6807\uFF1B\u9886\u57DF\u6307\u6807\u7531\u6A21\u5757\u6807\u51C6\u5E26\u5165\uFF0C\u4E0D\u80FD\u501F\u6B64\u5192\u7528" })),
        minPeriods: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1 }))
      }), { description: "\u672C\u6B21\u7528\u6237\u8981\u6C42\u5F62\u6210\u7684\u53EF\u9A8C\u6536\u6761\u4EF6\uFF1B\u8F93\u5165\u4E3B\u4F53/\u671F\u95F4/\u53E3\u5F84\u53D8\u5316\u4F1A\u5F62\u6210\u65B0\u7684\u5951\u7EA6\u7248\u672C" }))
    }))
  }));
  define("af_plan_update", "\u66F4\u65B0\u8BA1\u5212\u8282\u70B9\u72B6\u6001\u3002updates:[{nodeId,status,note?}]", typebox_exports.Object({
    updates: typebox_exports.Array(typebox_exports.Object({ nodeId: typebox_exports.String(), status: typebox_exports.String(), note: typebox_exports.Optional(typebox_exports.String()) }))
  }));
  define("af_delegate", "\u59D4\u6D3E\u4E13\u4E1A\u5B50 Agent\uFF0C\u7ACB\u5373\u8FD4\u56DE executionId\u3002\u5FC5\u987B\u5DF2\u6709 af_plan \u58F0\u660E\u7684\u8282\u70B9\u5951\u7EA6\uFF08\u8303\u56F4/\u4F9D\u636E/\u8F93\u5165/\u4F9D\u8D56/\u6807\u51C6\uFF09\uFF0C\u6807\u51C6\u7248\u672C\u968F\u4EFB\u52A1\u4E0B\u53D1\uFF1B\u7F3A\u5C11\u6807\u51C6\u6216\u89D2\u8272\u4E0D\u7B26\u4F1A\u88AB\u62D2\u7EDD\u3002acceptance/expectedOutput \u4EC5\u4E3A\u517C\u5BB9\u5B57\u6BB5\uFF0C\u4E0D\u80FD\u66FF\u4EE3\u8BA1\u5212\u4E2D\u7684\u6807\u51C6\u3002", typebox_exports.Object({
    role: typebox_exports.String(),
    nodeId: typebox_exports.String(),
    goal: typebox_exports.String(),
    acceptance: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    expectedOutput: typebox_exports.Optional(typebox_exports.String()),
    materials: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String()))
  }));
  const RevisionItem = typebox_exports.Object({
    standardId: typebox_exports.String(),
    location: typebox_exports.String(),
    issue: typebox_exports.String(),
    expectedChange: typebox_exports.String(),
    keep: typebox_exports.Optional(typebox_exports.String()),
    editTargets: typebox_exports.Array(typebox_exports.Object({
      path: typebox_exports.String({ description: "content \u5185\u5177\u4F53 JSON Pointer\uFF1B\u8868\u683C\u4E0B\u6807\u4ECE 0 \u5F00\u59CB\uFF0C\u5FC5\u987B\u6838\u5BF9\u5B9E\u9645\u884C\u5217" }),
      quote: typebox_exports.Optional(typebox_exports.String({ description: "\u5B57\u7B26\u4E32\u4E2D\u552F\u4E00\u7684\u5B8C\u6574\u5F85\u66FF\u6362\u7247\u6BB5" })),
      before: typebox_exports.Optional(typebox_exports.Any({ description: "\u539F\u503C\uFF1B\u5220\u9664\u6761\u76EE\u63D0\u4F9B\u5B8C\u6574\u539F\u503C\uFF0C\u6574\u884C\u66FF\u6362\u63D0\u4F9B\u539F\u884C\u6570\u7EC4" })),
      rowLabel: typebox_exports.Optional(typebox_exports.Any({ description: "\u8868\u683C\u5355\u5143\u683C\u5FC5\u586B\uFF1A\u8BE5\u884C\u6807\u7B7E\u5B9E\u9645\u503C\uFF1B\u9ED8\u8BA4\u7B2C\u4E00\u5217\uFF0C\u7528 rowLabelColumn \u53EF\u9009\u62E9\u6307\u6807\u540D\u79F0\u5217\uFF0C\u907F\u514D\u76F8\u540C\u539F\u503C\u5BFC\u81F4\u5B9A\u4F4D\u9519\u884C" })),
      rowLabelColumn: typebox_exports.Optional(typebox_exports.Integer({ minimum: 0, description: "\u884C\u6807\u7B7E\u6240\u5728\u5217\uFF0C\u4ECE 0 \u5F00\u59CB\uFF0C\u9ED8\u8BA4 0" })),
      columnLabel: typebox_exports.Optional(typebox_exports.Any({ description: "\u8868\u683C\u5355\u5143\u683C\u5FC5\u586B\uFF1A\u8BE5\u5217\u5B9E\u9645\u8868\u5934" })),
      append: typebox_exports.Optional(typebox_exports.Boolean()),
      remove: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u5220\u9664\u8BE5\u5BF9\u8C61\u5C5E\u6027\u6216\u6570\u7EC4\u5143\u7D20\uFF1B\u4E0D\u4E0E quote/append \u6DF7\u7528" }))
    })),
    checks: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
      path: typebox_exports.String(),
      kind: typebox_exports.Union([typebox_exports.Literal("equals"), typebox_exports.Literal("contains"), typebox_exports.Literal("notContains"), typebox_exports.Literal("absent")]),
      value: typebox_exports.Optional(typebox_exports.Any())
    }), { description: "\u5408\u5E76\u540E\u7684\u53EF\u9A8C\u8BC1\u5B8C\u6210\u6761\u4EF6\u3002\u68C0\u67E5\u65E7\u8BF4\u6CD5\u6B8B\u7559\u3001\u503C/\u72B6\u6001\u4E00\u81F4\u6216\u5C5E\u6027\u5220\u9664\uFF1B\u4E1A\u52A1\u6B63\u786E\u6027\u4ECD\u7531\u4E3B Agent \u5BA1\u6838" }))
  });
  define("af_update_assignment", "\u7ED9\u672C\u4EFB\u52A1\u4E13\u4E1A\u6267\u884C\u8865\u5145\u8981\u6C42\u6216\u7B54\u590D\u5185\u90E8\u534F\u8C03\u8BF7\u6C42\uFF1B\u56DE\u590D\u65F6\u643A requestId\uFF0C\u5185\u5BB9\u4EE5 note \u4FDD\u5B58\u3002\u6F0F\u6388\u6743\u4F4D\u7F6E\u7528 revisionScope \u5728\u540C\u4E00\u8F6E\u8FFD\u52A0\uFF0C\u907F\u514D\u91CD\u4EA4\u548C\u91CD\u6D3E\uFF1B\u9700\u8BFB\u53D6\u6700\u65B0 review.id \u4E0E scopeDigest\u3002", typebox_exports.Object({
    executionId: typebox_exports.String(),
    requestId: typebox_exports.Optional(typebox_exports.String()),
    goal: typebox_exports.Optional(typebox_exports.String()),
    note: typebox_exports.Optional(typebox_exports.String()),
    revisionScope: typebox_exports.Optional(typebox_exports.Object({ baseResultId: typebox_exports.String(), candidateDigest: typebox_exports.String(), reviewId: typebox_exports.String(), scopeDigest: typebox_exports.String(), items: typebox_exports.Array(RevisionItem) }))
  }));
  define("af_recover_execution", "\u6062\u590D\u672C\u4EFB\u52A1\u5931\u8D25/\u505C\u6B62/\u72B6\u6001\u4E0D\u660E\u7684\u4E13\u4E1A\u6267\u884C\uFF0C\u6CBF\u7528\u539F\u89D2\u8272\u548C\u5951\u7EA6\u3002decision=retry|restart|resume\uFF1B\u5F85\u5BA1\u987B\u5148\u5BA1\u6838\uFF0C\u4E0D\u80FD\u63A5\u7BA1\u6216\u53D6\u6D88\u7528\u6237\u95EE\u9898\u3002", typebox_exports.Object({
    executionId: typebox_exports.String(),
    decision: typebox_exports.String(),
    note: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_context_read", "\u8BFB\u53D6\u4EFB\u52A1\u4E0A\u4E0B\u6587\u3002\u9ED8\u8BA4\u8FD4\u56DE\u7D22\u5F15\uFF08\u4E8B\u5B9E\u3001\u8BA1\u5212\u3001\u6750\u6599\u3001\u5B50\u7ED3\u679C\u3001\u7ED3\u8BBA+\u6307\u6807\u53D6\u503C+\u5224\u5B9A\u8BA1\u6570\uFF09\uFF0C\u7D22\u5F15\u6309\u9700\u5206\u9875\uFF1B\u8D85\u5927\u5355\u9879\u7ED3\u679C\u8FD4\u56DE contentPage \u548C read\uFF0C\u6309 read \u53C2\u6570\u7EED\u8BFB\uFF0C\u62FC\u63A5 content \u540E\u5F97\u5230\u5B8C\u6574 JSON\uFF0CcontentDigest \u9632\u6B62\u8DE8\u7248\u672C\u62FC\u63A5\uFF0C\u4E0D\u8981\u91CD\u590D\u8BA1\u7B97\u3002section=report_validation \u6309 diagnosticsSeq \u8BFB\u53D6\u4E0D\u53EF\u53D8\u5B8C\u6574\u9884\u68C0\u8BCA\u65AD\uFF0CreportSection \u6309\u7AE0\u8FC7\u6EE4\uFF0Coffset/limit \u6309\u6761\u5206\u9875\uFF1BdetailPaged \u9879\u4EE5 issueIndex \u52A0 offset/limit \u6309\u5B57\u7B26\u8BFB\u53D6\uFF0C\u7FFB\u9875\u65E0\u9700\u91CD\u65B0\u9884\u68C0\uFF1Bsection=assignment \u8BFB\u53D6\u672C\u8282\u70B9\u59D4\u6D3E\u76EE\u6807\u3001\u8865\u5145\u7EA0\u6B63\u4E0E\u6700\u65B0\u5408\u5E76\u540E\u7684 rework\uFF08\u542B reviewId\u3001scopeDigest \u4E0E\u5B8C\u6574 editTargets\uFF09\uFF1Bsection=published_report \u8BFB\u53D6\u6700\u65B0\u5DF2\u53D1\u5E03\u62A5\u544A\u4EE5\u590D\u7528\u4FEE\u8BA2\uFF1Bsection=report_drafts \u8BFB\u53D6\u8349\u7A3F\u7D22\u5F15\uFF0CreportSection \u6307\u5B9A\u7AE0\u8282\u3001offset/limit \u6309\u5B57\u7B26\u5206\u9875\uFF1Bsection=obligations \u8BFB\u53D6\u4EFB\u52A1\u51BB\u7ED3\u7684\u4E1A\u52A1\u5C65\u7EA6\u6E05\u5355\uFF0CreportSection \u6309\u7AE0\u8FC7\u6EE4\u540E\u6309 offset/limit \u5206\u9875\uFF1Bsection=findings|results|materials|facts|plan \u5355\u72EC\u7FFB\u9875\uFF08offset/limit\uFF0C\u53EF\u6309 role \u8FC7\u6EE4\uFF09\uFF1BfindingId/key \u8BFB\u5355\u6761\u7ED3\u8BBA\u8BE6\u60C5\uFF1BclaimSelector=metric@period#scope!findingId \u53EF\u6309\u5DF2\u7ED1\u5B9A finding \u7CBE\u786E\u9009\u62E9\uFF0C\u7701\u7565 findingId \u65F6\u4FDD\u7559\u4E3B\u4F53/\u53E3\u5F84\u51B2\u7A81\uFF1BinputPath=[\u516C\u5F0F\u53D8\u91CF,...] \u6309\u5C42\u5C55\u5F00\u539F\u59CB\u8BA1\u7B97\u94FE\uFF1BresultId \u8BFB\u5B50\u7ED3\u679C\u8BE6\u60C5\uFF08\u9ED8\u8BA4\u7CBE\u7B80\u7701\u7565\u5197\u957F frozen\uFF0C\u53EF\u901A\u8FC7 view=review|content|semantic_review|frozen \u5B9A\u5411\u8BFB\u53D6\uFF09\u3002", typebox_exports.Object({
    section: typebox_exports.Optional(typebox_exports.String()),
    view: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("default"), typebox_exports.Literal("review"), typebox_exports.Literal("content"), typebox_exports.Literal("semantic_review"), typebox_exports.Literal("frozen")])),
    reportSection: typebox_exports.Optional(typebox_exports.String()),
    textSearch: typebox_exports.Optional(typebox_exports.String({ minLength: 1, description: "\u4EC5 section=report_drafts\uFF1A\u53EA\u8BFB\u641C\u7D22\u8349\u7A3F\u6B63\u6587\u7684\u7CBE\u786E\u539F\u6587\uFF0C\u53EF\u6309 reportSection \u8FC7\u6EE4\uFF1B\u8FD4\u56DE\u547D\u4E2D\u6B21\u6570\u3001\u884C\u53F7\u548C\u4E0A\u4E0B\u6587\uFF0Coffset/limit \u6309\u547D\u4E2D\u6761\u76EE\u5206\u9875\u3002\u68C0\u67E5\u65E7\u9519\u8BEF\u662F\u5426\u6B8B\u7559\u7528\u6B64\u5B57\u6BB5\uFF0C\u4E0D\u8981\u7528 bodyEdits \u6216\u66FF\u6362\u4E3A X \u8BD5\u63A2\u3002" })),
    diagnosticsSeq: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1 })),
    issueIndex: typebox_exports.Optional(typebox_exports.Integer({ minimum: 0 })),
    contentOffset: typebox_exports.Optional(typebox_exports.Integer({ minimum: 0, description: "\u8D85\u5927\u4E0A\u4E0B\u6587\u7ED3\u679C\u7684\u5B57\u7B26\u5206\u9875\u8D77\u70B9\uFF1B\u6309\u8FD4\u56DE read \u7EE7\u7EED\uFF0C\u4E0D\u4E0E\u6761\u76EE offset \u6DF7\u7528" })),
    contentLimit: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1, maximum: 24e3 })),
    contentDigest: typebox_exports.Optional(typebox_exports.String({ description: "\u7EED\u8BFB\u65F6\u4F7F\u7528\u8FD4\u56DE\u7684\u6458\u8981\uFF0C\u9632\u6B62\u62FC\u63A5\u4E0D\u540C\u7248\u672C\uFF1B\u53D1\u751F\u53D8\u5316\u65F6\u4ECE\u9996\u7247\u91CD\u65B0\u8BFB\u53D6" })),
    role: typebox_exports.Optional(typebox_exports.String()),
    offset: typebox_exports.Optional(typebox_exports.Number()),
    limit: typebox_exports.Optional(typebox_exports.Number()),
    findingId: typebox_exports.Optional(typebox_exports.String()),
    claimSelector: typebox_exports.Optional(typebox_exports.String({ description: "metric@period#scope \u6216 metric@period#scope!findingId\uFF1B\u5355\u72EC\u4F7F\u7528\u5217\u51FA\u5339\u914D\u5019\u9009\u4E0EfindingId\uFF0C\u4FDD\u7559\u4E3B\u4F53/\u53E3\u5F84\u51B2\u7A81\uFF0C\u4E0D\u81EA\u52A8\u9009\u6700\u65B0\uFF1B!findingId \u53EA\u80FD\u9009\u62E9\u672C\u4EFB\u52A1\u5DF2\u7ED1\u5B9A finding\uFF0C\u7ED3\u5408 findingId \u8BFB\u53D6\u8BA1\u7B97\u94FE" })),
    inputPath: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    key: typebox_exports.Optional(typebox_exports.String()),
    resultId: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_context_commit", "\u63D0\u4EA4\u5171\u4EAB\u4E8B\u5B9E\u3002", typebox_exports.Object({
    key: typebox_exports.String(),
    value: typebox_exports.String(),
    sourceRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    baseContextVersion: typebox_exports.Optional(typebox_exports.Number())
  }));
  define("af_progress_snapshot", "\u8BFB\u53D6\u5F53\u524D\u4EFB\u52A1\u6240\u6709\u6267\u884C\u3001\u8BA1\u5212\u8282\u70B9\u3001\u5F85\u9A8C\u6536\u7ED3\u679C\u4E0E\u5F85\u7B54\u590D\u8BF7\u6C42\uFF1B\u7528\u4E8E\u56DE\u7B54\u8FDB\u5EA6\u95EE\u9898\u3002", Empty);
  define("af_apply_requirement", '\u5FC5\u987B\u533A\u5206 changeKind\uFF1Arequirement=\u9700\u6C42/\u6807\u51C6\u6539\u53D8\uFF1Brevision=\u539F\u6807\u51C6\u4E0B\u5C40\u90E8\u5185\u5BB9\u4FEE\u8BA2\uFF0C\u4FDD\u7559\u9A8C\u6536\u6807\u51C6\uFF0C\u4E0D\u9700\u91CD\u65B0\u89C4\u5212\uFF1Bpresentation=\u5C55\u793A\u8C03\u6574\uFF0C\u4E0D\u91CD\u7F6E\u4EFB\u4F55\u6210\u679C\u3002\u4EC5\u4F9D\u8D56\u590D\u6838\u7528 af_review_result\u3002content \u5FC5\u586B\uFF1B\u5C40\u90E8\u53D8\u66F4\u4F20 affectedNodes\uFF08\u8282\u70B9 id \u6216\u89D2\u8272\u540D\uFF09\uFF0C\u786E\u8BA4\u5168\u4EFB\u52A1\u53D8\u5316\u5FC5\u987B\u663E\u5F0F\u4F20 scope="global"\uFF1B\u4EC5\u534F\u8C03\u65E2\u6709\u6267\u884C\u963B\u585E\u65F6\u4E0D\u8981\u8C03\u7528\u3002\u670D\u52A1\u7AEF\u4F1A\u505A\u4E0B\u6E38\u95ED\u5305\u3001\u91CD\u7F6E\u8282\u70B9\u3001\u4F5C\u5E9F\u65E7\u7ED3\u679C\u4E0E\u5931\u6548\u5F15\u7528\u3002', typebox_exports.Object({
    changeKind: typebox_exports.Union([typebox_exports.Literal("requirement"), typebox_exports.Literal("revision"), typebox_exports.Literal("presentation")]),
    content: typebox_exports.String(),
    affectedNodes: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    scope: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("global"), typebox_exports.Literal("nodes")]))
  }));
  define("af_progress", "\u4E0A\u62A5\u8FDB\u5EA6\u3002label, percent, detail\u3002", typebox_exports.Object({
    label: typebox_exports.String(),
    percent: typebox_exports.Optional(typebox_exports.Number()),
    detail: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_ask_user", '\u4E3B Agent \u5411\u7528\u6237\u5F02\u6B65\u63D0\u95EE\u5E76\u7ACB\u5373\u8FD4\u56DE WAITING_USER_ASYNC\uFF08\u4E0D\u963B\u585E\u5176\u4ED6\u5E76\u53D1\u8282\u70B9\u7684\u9A8C\u6536\u4E0E\u6D3E\u53D1\uFF09\uFF1Bblocking="task" \u8868\u793A\u5168\u4EFB\u52A1\u524D\u7F6E\u963B\u585E\uFF0Cblocking="advisory"\uFF08\u9ED8\u8BA4\uFF09\u8868\u793A\u5C40\u90E8\u7F3A\u53E3/\u5F81\u8BE2\u4E0D\u963B\u585E\u5176\u4ED6\u8282\u70B9\u4E0E\u9884\u4EA4\u4ED8\u3002\u7528\u6237\u7B54\u590D\u540E\u7CFB\u7EDF\u81EA\u52A8\u5524\u9192\u4E3B Agent\u3002\u4E13\u4E1A Agent \u8C03\u7528\u65F6\u53EA\u628A\u95EE\u9898\u4EA4\u7ED9\u4E3B Agent\uFF0C\u8FD4\u56DE ESCALATED\uFF0C\u901A\u8FC7 context_read(section=coordination) \u8BFB\u53D6\u534F\u8C03\u56DE\u590D\u3002', typebox_exports.Object({
    question: typebox_exports.String(),
    options: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    allowText: typebox_exports.Optional(typebox_exports.Boolean()),
    factKey: typebox_exports.Optional(typebox_exports.String()),
    kind: typebox_exports.Optional(typebox_exports.String()),
    title: typebox_exports.Optional(typebox_exports.String()),
    blocking: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("advisory"), typebox_exports.Literal("task")]))
  }));
  define("af_submit_result", "\u8FD4\u5DE5\u5FC5\u987B\u8BFB\u53D6\u539F\u7A3F\u548C\u6700\u65B0\u9000\u56DE\u610F\u89C1\uFF0C\u4F7F\u7528 revision \u63D0\u4EA4\u5C40\u90E8\u8865\u4E01\uFF0C\u4E0D\u4F20 content\uFF0C\u4E0D\u91CD\u5199\u5168\u6587\uFF1B\u672A\u88AB\u9000\u56DE\u7684\u6807\u51C6\u56DE\u5E94\u3001\u6B63\u6587\u3001\u8868\u683C\u548C\u6765\u6E90\u7531\u670D\u52A1\u7AEF\u7EE7\u627F\u3002\u63D0\u4EA4\u5B50\u6267\u884C\u7ED3\u679C\u5E76\u7B49\u5F85\u4E3B Agent \u9A8C\u6536\u3002\u5FC5\u987B\u6309\u4EFB\u52A1\u4E0B\u53D1\u7684\u5F53\u524D\u5951\u7EA6\u9010\u9879\u56DE\u5E94 standardResponses\uFF08met \u7ED1\u5B9A\u771F\u5B9E finding/\u8BC1\u636E/\u6587\u4EF6\u6216\u7ED3\u679C\u539F\u6587\uFF1B\u6307\u6807\u5F15\u7528\u5DF2\u786E\u8BA4 claim \u6216\u5B9E\u9645\u8BC1\u636E\uFF0C\u8986\u76D6\u662F\u5426\u5145\u5206\u4EA4\u4E3B Agent \u5BA1\u6838\uFF1Bnot_applicable \u8BF4\u660E\u4F9D\u636E\uFF09\uFF1B\u5951\u7EA6\u88AB\u91CD\u89C4\u5212\u66FF\u4EE3\u540E\u65E7\u6267\u884C\u4E0D\u80FD\u518D\u63D0\u4EA4\u3002\u672A\u6EE1\u8DB3\u9879\u4E5F\u53EF\u63D0\u4EA4\u5F85\u5BA1\uFF0C\u5FC5\u987B\u5982\u5B9E\u8BF4\u660E\u539F\u56E0\u548C\u5F71\u54CD\uFF1B\u63D0\u4EA4\u4E0D\u7B49\u4E8E\u901A\u8FC7\u6216\u6388\u6743\u7F29\u51CF\u8303\u56F4\u3002\u671F\u95F4/\u53E3\u5F84\u6587\u5B57\u3001\u56DE\u5E94\u91CA\u4E49\u7531\u4E3B Agent \u7ED3\u5408\u51BB\u7ED3\u8BC1\u636E\u8BED\u4E49\u5BA1\u6838\uFF0C\u4E0D\u4E3A\u5185\u90E8\u8868\u8FBE\u5DEE\u5F02\u5411\u7528\u6237\u7D22\u8981\u6388\u6743\u3002content \u662F\u6A21\u5757\u6700\u7EC8\u53D1\u5E03\u8F7D\u8377\uFF08body/tables/charts/data/checks\uFF09\uFF0C\u6B63\u6587\u6570\u5B57\u5FC5\u987B\u6765\u81EA\u5DF2\u786E\u8BA4 claim\uFF1BallowedLiterals \u4EC5\u63A5\u53D7\u5E26\u51FA\u5904\u7684\u65E5\u671F/\u65F6\u95F4/\u7F16\u53F7\u5BF9\u8C61\uFF0C\u4E0D\u63A5\u53D7\u4E1A\u52A1\u8BED\u53E5\u3002\u5DF2\u6709 af_calculate/af_finding_commit \u7ED3\u8BBA\u901A\u8FC7 findingRefs \u5F15\u7528\u672C\u6267\u884C CONFIRMED findingId\uFF0C\u4E0D\u91CD\u5199 claims/derivation\u3002findings \u4EC5\u63D0\u4EA4\u65B0\u589E\u7ED3\u8BBA\uFF1A\u6570\u5B57\u653E claims\uFF0C\u670D\u52A1\u7AEF\u91CD\u65B0\u6838\u7B97\u3002summary \u7B80\u660E\uFF0C\u672A\u5B8C\u6210\u9879\u653E unresolved\u3002", typebox_exports.Object({
    summary: typebox_exports.String(),
    previewOnly: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u4EC5\u5408\u5E76\u5C40\u90E8\u4FEE\u8BA2\u5E76\u68C0\u67E5\u5B8C\u6210\u6761\u4EF6\uFF0C\u8FD4\u56DE\u5408\u5E76\u7A3F\uFF1B\u4E0D\u4FDD\u5B58\u7ED3\u679C\u3001\u4E0D\u89E6\u53D1\u5BA1\u6838\u3002\u6B63\u5F0F\u63D0\u4EA4\u4ECD\u6821\u9A8C\u8BC1\u636E\u548C\u5951\u7EA6" })),
    revision: typebox_exports.Optional(typebox_exports.Object({
      baseResultId: typebox_exports.String(),
      candidateDigest: typebox_exports.String(),
      scopeDigest: typebox_exports.Optional(typebox_exports.String({ description: "\u6700\u65B0 review.scopeDigest\uFF1B\u540C\u8F6E\u8865\u5145\u4FEE\u6539\u8303\u56F4\u540E\u5FC5\u586B\uFF0C\u9632\u6B62\u6309\u65E7\u8303\u56F4\u63D0\u4EA4" })),
      changes: typebox_exports.Array(typebox_exports.Object({ item: typebox_exports.Integer({ minimum: 0 }), target: typebox_exports.Integer({ minimum: 0 }), value: typebox_exports.Optional(typebox_exports.Any()) }), { description: "item \u4E3A\u6700\u65B0 reworkItems \u4E0B\u6807\uFF0Ctarget \u4E3A\u8BE5\u9879 editTargets \u4E0B\u6807\uFF0C\u5747\u4ECE 0 \u5F00\u59CB\u3002\u4E00\u6B21\u63D0\u4EA4\u5168\u90E8\u6307\u5B9A\u66FF\u6362\u4F4D\u7F6E\uFF0C\u6B63\u6587\u3001\u8868\u683C\u540C\u65F6\u540C\u6B65\uFF1B\u4EC5\u4F20\u8BE5\u4F4D\u7F6E\u7684\u65B0\u7247\u6BB5\u6216\u5355\u5143\u683C\u503C\u3002\u7EAF\u8865\u8BC1\u4E14\u6CA1\u6709\u66FF\u6362\u4F4D\u7F6E\u65F6\u53EF\u4F20\u7A7A\u6570\u7EC4\u3002\u5176\u4F59\u5185\u5BB9\u7EE7\u627F\u539F\u7A3F" }),
      findingReplacements: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({ from: typebox_exports.String(), to: typebox_exports.String() }), { description: "\u53EA\u66FF\u6362\u9000\u56DE\u6807\u51C6\u4F7F\u7528\u7684\u9519\u8BEF\u7ED3\u8BBA\uFF0Cto \u4E3A\u5DF2\u6838\u5B9E\u7684\u65B0 findingId\uFF1B\u5176\u4ED6\u6765\u6E90\u81EA\u52A8\u4FDD\u7559" }))
    })),
    limitedReason: typebox_exports.Optional(typebox_exports.String({ description: "\u7528\u6237\u5DF2\u660E\u786E\u6388\u6743\u9650\u5B9A\u8303\u56F4\u65F6\u5FC5\u586B\uFF1B\u8BF4\u660E\u6388\u6743\u6765\u6E90\u3001\u672A\u6EE1\u8DB3\u6807\u51C6\u3001\u8D44\u6599\u9650\u5236\u548C\u4EA4\u4ED8\u5F71\u54CD\u3002\u4EC5\u7528\u4E8E\u53D7\u9650\u7814\u7A76\u7ED3\u679C\uFF0C\u4E0D\u5F97\u89C6\u4E3A\u5B8C\u6574\u901A\u8FC7" })),
    content: typebox_exports.Optional(typebox_exports.Record(typebox_exports.String(), typebox_exports.Any(), { description: "\u6A21\u5757\u6700\u7EC8\u5185\u5BB9\uFF1Abody\u3001tables\u3001charts\u3001data\u3001checks\uFF1BallowedLiterals \u4EC5\u7528\u4E8E\u5E26 source/evidenceId \u7684\u65E5\u671F/\u65F6\u95F4/\u7F16\u53F7\u5BF9\u8C61\uFF08type=date|time|identifier|code\uFF0C\u65F6\u95F4 HH:MM[:SS]\uFF0C\u652F\u6301\u666E\u901A/\u65B0\u80FD\u6E90\u8F66\u724C\uFF09" })),
    standardResponses: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
      standardId: typebox_exports.String(),
      status: typebox_exports.Union([typebox_exports.Literal("met"), typebox_exports.Literal("not_met"), typebox_exports.Literal("not_applicable")]),
      location: typebox_exports.Optional(typebox_exports.String({ description: "\u5BF9\u5E94\u4EA4\u4ED8\u5185\u5BB9\u7684\u4F4D\u7F6E\uFF08\u7AE0\u8282\u3001\u6BB5\u843D\u3001\u8868\u683C\u6216\u8BA1\u7B97\u7ED3\u679C\uFF09" })),
      findingRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u672C\u6267\u884C\u5DF2\u786E\u8BA4\u7684 findingId\uFF1B\u6807\u51C6\u8981\u6C42\u6307\u6807\u65F6\u5FC5\u987B\u6709\u5BF9\u5E94 claim" })),
      evidenceRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u672C\u4EFB\u52A1\u5DF2\u5B58\u5728\u7684 evidenceId\uFF1B\u4E0D\u5B58\u5728\u7684\u5F15\u7528\u4F1A\u88AB\u62D2\u7EDD" })),
      artifactRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u672C\u4EFB\u52A1\u5DF2\u5B58\u5728\u7684\u4EA4\u4ED8\u6587\u4EF6 id" })),
      quote: typebox_exports.Optional(typebox_exports.String({ description: "\u672C\u6B21\u7ED3\u679C\u7684\u4E00\u6BB5\u771F\u5B9E\u539F\u6587\uFF08\u4E0D\u5C11\u4E8E 8 \u5B57\uFF09\uFF0C\u5FC5\u987B\u51FA\u73B0\u5728 summary \u6216\u5F15\u7528\u7ED3\u8BBA\u4E2D" })),
      note: typebox_exports.Optional(typebox_exports.String({ description: "not_met / not_applicable \u5FC5\u987B\u8BF4\u660E\u539F\u56E0\u4E0E\u4F9D\u636E" }))
    }), { description: "\u9010\u9879\u56DE\u5E94\u4EFB\u52A1\u6807\u51C6\uFF1Bmet \u5FC5\u987B\u7ED1\u5B9A\u771F\u5B9E\u4EA4\u4ED8\uFF08finding/\u8BC1\u636E/\u6587\u4EF6/\u771F\u5B9E\u539F\u6587\uFF09\uFF0C\u521D\u6B21\u63D0\u4EA4\u5FC5\u9700\u6807\u51C6\u4E0D\u5F97\u9057\u6F0F\uFF0C\u672A\u6EE1\u8DB3\u9879\u5982\u5B9E\u6807 not_met\uFF1Brevision \u65F6\u4EC5\u4F20\u9000\u56DE\u6807\u51C6\u7684\u66F4\u65B0\uFF0C\u5176\u4F59\u81EA\u52A8\u7EE7\u627F" })),
    findingRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u672C\u4EFB\u52A1\u3001\u672C\u6267\u884C\u5DF2\u4FDD\u5B58\u4E14 CONFIRMED \u7684 findingId\uFF1B\u5B8C\u6574\u8BA1\u7B97\u94FE\u7531\u670D\u52A1\u7AEF\u5173\u8054" })),
    findings: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
      key: typebox_exports.String(),
      title: typebox_exports.String(),
      statement: typebox_exports.String(),
      evidenceRefs: typebox_exports.Array(typebox_exports.String()),
      claims: typebox_exports.Optional(typebox_exports.Array(ClaimSchema)),
      citations: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
      confidence: typebox_exports.Optional(typebox_exports.String())
    }))),
    artifactRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    evidenceRefs: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    unresolved: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String()))
  }));
  define("af_review_result", "\u4E3B Agent \u6309\u7ED3\u679C\u7684\u5F53\u524D\u6709\u6548\u5951\u7EA6\u9010\u9879\u9A8C\u6536\u3002\u5951\u7EA6\u5DF2\u88AB\u91CD\u89C4\u5212\u66FF\u4EE3\u3001\u4F9D\u8D56\u7ED3\u679C\u7248\u672C\u5DF2\u5931\u6548\u6216\u63D0\u4EA4\u5F15\u7528\u4E0D\u5B9E\uFF0C\u5747\u4E0D\u80FD\u63A5\u53D7\u3002\u8BFB\u53D6 semanticReview\u3001numericObservation \u548C\u51BB\u7ED3\u5019\u9009\uFF0C\u6309\u4E1A\u52A1\u542B\u4E49\u6838\u5B9E\u671F\u95F4\u3001\u53E3\u5F84\u4E0E\u8BC1\u636E\u8986\u76D6\uFF1B\u4E0D\u4EE5\u5B57\u9762\u4E00\u81F4\u4EE3\u66FF\u5224\u65AD\uFF0C\u4E5F\u4E0D\u628A\u4F5C\u8005\u7684 met \u5F53\u4F5C\u901A\u8FC7\u3002accept \u5FC5\u987B\u4E3A\u6BCF\u6761\u5FC5\u9700\u6807\u51C6\u8BB0\u5F55 pass \u4E0E\u5177\u4F53\u4F9D\u636E\u548C\u7591\u70B9\u5904\u7F6E\uFF1Brework \u5FC5\u987B\u9010\u6761\u6307\u51FA\u6807\u51C6\u3001\u4F4D\u7F6E\u3001\u95EE\u9898\u4E0E\u9884\u671F\u4FEE\u6539\u7ED3\u679C\uFF0C\u7531\u539F\u8D23\u4EFB\u65B9\u4FEE\u8BA2\uFF0C\u4E0D\u80FD\u4EE3\u66FF\u6539\u5199\u3002", typebox_exports.Object({
    previewOnly: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u5148\u6821\u9A8C\u5B8C\u6574\u4FEE\u6539\u8981\u6C42\u5E76\u8FD4\u56DE\u5B9E\u9645\u884C\u5217\u4E0A\u4E0B\u6587\uFF0C\u4E0D\u6267\u884C\u9000\u56DE\u3001\u4E0D\u521B\u5EFA\u65B0\u4E00\u8F6E" })),
    resultId: typebox_exports.String(),
    decision: typebox_exports.String(),
    feedback: typebox_exports.Optional(typebox_exports.String()),
    allowPreviousRequirement: typebox_exports.Optional(typebox_exports.Boolean()),
    resultVersion: typebox_exports.Optional(typebox_exports.Number({ description: "\u5BA1\u6838\u5BF9\u5E94\u7684\u7ED3\u679C\u7248\u672C\uFF1B\u4E0E\u5F53\u524D\u7248\u672C\u4E0D\u4E00\u81F4\u65F6\u62D2\u7EDD\uFF0C\u907F\u514D\u65E7\u7248\u672C\u88AB\u8BEF\u5BA1" })),
    candidateDigest: typebox_exports.Optional(typebox_exports.String({ description: "\u4F7F\u7528 af_context_read(resultId) \u7684 result.candidateDigest \u6216\u5206\u9875\u5916\u5C42 resultIdentity.candidateDigest\uFF1B\u4E0D\u8981\u7528\u7FFB\u9875\u7684 contentPage.digest\u3002\u4E0E\u51BB\u7ED3\u5019\u9009\u4E0D\u4E00\u81F4\u65F6\u62D2\u7EDD" })),
    contentDigest: typebox_exports.Optional(typebox_exports.String({ description: "\u9884\u671F\u6B63\u6587\u6458\u8981\uFF08\u5386\u53F2\u517C\u5BB9\uFF09\uFF1B\u4E0E\u7ED3\u679C\u6B63\u6587\u4E0D\u4E00\u81F4\u65F6\u62D2\u7EDD" })),
    standardReviews: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
      standardId: typebox_exports.String(),
      verdict: typebox_exports.Union([typebox_exports.Literal("pass"), typebox_exports.Literal("fail")]),
      basis: typebox_exports.Optional(typebox_exports.String({ description: "\u5224\u65AD\u4F9D\u636E\uFF1A\u6838\u5BF9\u7684\u6570\u503C\u3001\u6765\u6E90\u3001\u89E3\u91CA\u6216\u4F9D\u8D56\u7ED3\u679C" })),
      note: typebox_exports.Optional(typebox_exports.String())
    }), { description: "accept \u65F6\u5FC5\u987B\u8986\u76D6\u5168\u90E8\u5FC5\u9700\u6807\u51C6\u4E14\u5168\u90E8 pass" })),
    reworkItems: typebox_exports.Optional(typebox_exports.Array(RevisionItem, { description: "\u4E00\u6B21\u5217\u51FA\u5F53\u524D\u5019\u9009\u5168\u90E8\u5B9E\u8D28\u95EE\u9898\u3001\u5B8C\u6574\u4FEE\u6539\u8303\u56F4\u548C\u5B8C\u6210\u6761\u4EF6" }))
  }));
  define("af_web_search", "\u516C\u7F51\u68C0\u7D22\uFF08\u9ED8\u8BA4 DeepSeek \u641C\u7D22 API\uFF0C\u5931\u8D25\u56DE\u9000 HTML \u5F15\u64CE\uFF09\u3002query, limit?, oriQuestion?\u3002\u8FD4\u56DE engine\u3001results[title,url,snippet,summary?,siteName?,date?,authority?,rerankScore?]\u3002\u7ED3\u679C\u4E0D\u662F\u8BC1\u636E\uFF0C\u9700 web_fetch \u6216\u6750\u6599\u5F15\u7528\u3002", typebox_exports.Object({
    query: typebox_exports.String(),
    limit: typebox_exports.Optional(typebox_exports.Number()),
    oriQuestion: typebox_exports.Optional(typebox_exports.String()),
    page: typebox_exports.Optional(typebox_exports.Number())
  }));
  define("af_web_fetch", '\u6293\u53D6\u7F51\u9875\u5E76\u8FD4\u56DE\u6B63\u6587 Markdown/\u7EAF\u6587\u672C\u4E0E evidenceId\uFF08\u9ED8\u8BA4 DeepSeek Fetch API\uFF0C\u5931\u8D25/PDF \u56DE\u9000 AF \u672C\u5730\u6293\u53D6\uFF1B\u540C\u4EFB\u52A1\u81EA\u52A8\u590D\u7528\u89C4\u8303\u5316 URL \u4E0E\u5185\u5BB9\u53BB\u91CD\u7F13\u5B58\uFF09\u3002\u957F\u6587\u6863\u5EFA\u8BAE\u5148\u4F20 mode="locate" + focus \u4E00\u6B21\u83B7\u53D6\u6240\u6709\u5173\u952E\u8BCD\u504F\u79FB\u7D22\u5F15\uFF0C\u518D\u6309 offset \u7528 mode="read" \u7CBE\u51C6\u8BFB\u53D6\uFF1B\u6216\u4F20 offset + focus + seekNext=true \u8DF3\u5230\u4E0B\u4E00\u4E2A\u547D\u4E2D\u5904\u3002\u8FD4\u56DE engine\u3001degraded?\u3001fallbacks?', typebox_exports.Object({
    url: typebox_exports.String(),
    focus: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    maxChars: typebox_exports.Optional(typebox_exports.Number()),
    offset: typebox_exports.Optional(typebox_exports.Number()),
    refresh: typebox_exports.Optional(typebox_exports.Boolean()),
    mode: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("read"), typebox_exports.Literal("locate")])),
    seekNext: typebox_exports.Optional(typebox_exports.Boolean()),
    limit: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1, maximum: 100 }))
  }));
  define("af_material_list", "\u5217\u51FA\u4EFB\u52A1\u6750\u6599\u7248\u672C\u53CA\u5DF2\u6293\u53D6\u7684\u516C\u5F00\u7F51\u9875\u7F13\u5B58\uFF08materials \u4E3A\u4E0A\u4F20\u4EF6\uFF0CwebSources \u4E3A\u672C\u4EFB\u52A1\u5DF2\u7F13\u5B58\u516C\u5F00\u6765\u6E90\u5E76\u542B authority\uFF09\u3002\u4E24\u8005\u5747\u53EF\u901A\u8FC7 materialVersionId \u7528 af_material_read \u8BFB\u53D6\uFF0C\u5DF2\u7F13\u5B58\u6765\u6E90\u65E0\u9700\u91CD\u590D af_web_fetch\u3002", Empty);
  define("af_material_read", '\u8BFB\u53D6\u6750\u6599\u6216\u5DF2\u7F13\u5B58\u516C\u5F00\u6765\u6E90\u7684\u6587\u672C\u5E76\u8FD4\u56DE\u5E26\u7CBE\u786E\u4F4D\u7F6E\u7684 evidenceId\u3002offset \u4E3A Unicode \u5B57\u7B26\u504F\u79FB\uFF1B\u957F\u6587\u6863\u53EF\u5148\u7528 mode="locate" + focus \u4E00\u6B21\u68C0\u7D22\u5168\u90E8\u547D\u4E2D\u504F\u79FB\u4E0E\u9884\u89C8\uFF0C\u518D\u7528 mode="read" \u8BFB\u53D6\u76EE\u6807\u9875\uFF1B\u9700\u4E00\u6B21\u8BFB\u53D6\u591A\u4E2A\u975E\u8FDE\u7EED\u7247\u6BB5\u65F6\u4F20 ranges\uFF08\u6700\u591A 8 \u6BB5\uFF0C\u6BCF\u6BB5 {offset,maxChars?}\uFF09\uFF1B\u6307\u5B9A offset \u65F6\u9ED8\u8BA4\u4EC5\u5728\u672C\u9875\u67E5\u627E\uFF0C\u4F20 seekNext=true \u53EF\u4ECE offset \u5411\u540E\u8DF3\u81F3\u4E0B\u4E00\u4E2A focus \u547D\u4E2D\u5904\u3002maxChars \u63A7\u5236\u6B63\u6587\u957F\u5EA6\u3002', typebox_exports.Object({
    materialVersionId: typebox_exports.String(),
    offset: typebox_exports.Optional(typebox_exports.Number()),
    maxChars: typebox_exports.Optional(typebox_exports.Number()),
    focus: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    mode: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("read"), typebox_exports.Literal("locate")])),
    seekNext: typebox_exports.Optional(typebox_exports.Boolean()),
    limit: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1, maximum: 100 })),
    ranges: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
      offset: typebox_exports.Integer({ minimum: 0 }),
      maxChars: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1, maximum: 12e4 }))
    }), { minItems: 1, maxItems: 8, description: "\u4E00\u6B21\u8BFB\u53D6\u591A\u4E2A\u975E\u8FDE\u7EED\u7A97\u53E3\uFF08\u6700\u591A 8 \u6BB5\uFF09\uFF1B\u5404\u6BB5\u72EC\u7ACB\u8FD4\u56DE offset/nextOffset/evidence\uFF0C\u4E0D\u53EF\u62FC\u63A5\u4E3A\u8FDE\u7EED\u6B63\u6587" }))
  }));
  define("af_table_parse", "\u89E3\u6790 CSV \u8868\u683C\u5E76\u8FD4\u56DE\u884C\u4E0E evidenceId\u3002materialVersionId", typebox_exports.Object({ materialVersionId: typebox_exports.String() }));
  const CalcItemSchema = typebox_exports.Object({
    key: typebox_exports.String(),
    title: typebox_exports.String(),
    statement: typebox_exports.String(),
    ruleId: typebox_exports.String(),
    inputs: typebox_exports.Record(typebox_exports.String(), typebox_exports.Union([CalculationClaimSchema, typebox_exports.Object({ findingId: typebox_exports.String(), metric: typebox_exports.String({ description: "\u6307\u6807\u540D\uFF1B\u671F\u95F4\u4E0E\u5206\u90E8\u53E3\u5F84\u5206\u522B\u586B\u5199 period\u3001scope" }), period: typebox_exports.Optional(typebox_exports.String()), scope: typebox_exports.Optional(typebox_exports.String({ description: "\u540C\u5E74\u591A\u4E2A\u5206\u90E8\u65F6\u5FC5\u586B\uFF0C\u7CBE\u786E\u9009\u62E9\u5DF2\u6709 claim \u53E3\u5F84\uFF1B\u4E0D\u6539\u53D8\u539F\u59CB\u53E3\u5F84" })) }), typebox_exports.Object({
      metric: typebox_exports.String(),
      value: typebox_exports.Number(),
      unit: typebox_exports.String(),
      entity: typebox_exports.String(),
      period: typebox_exports.String(),
      scope: typebox_exports.String(),
      assumption: typebox_exports.Object({ rationale: typebox_exports.String(), limitations: typebox_exports.String() })
    }), typebox_exports.Object({
      metric: typebox_exports.String(),
      unit: typebox_exports.String(),
      entity: typebox_exports.String(),
      period: typebox_exports.String(),
      scope: typebox_exports.String(),
      parameter: typebox_exports.Object({ choice: typebox_exports.String(), rationale: typebox_exports.String() })
    })]))
  });
  define("af_calculate", "\u7531\u4EFB\u52A1\u51BB\u7ED3\u9886\u57DF\u5305\u516C\u5F0F\u8BA1\u7B97\uFF0C\u7981\u6B62\u81EA\u586B\u7ED3\u679C\u3002\u652F\u6301\u5355\u6B21\u63D0\u4EA4\uFF08\u4F20 key/title/statement/ruleId/inputs\uFF09\u6216\u4E00\u6B21\u6279\u91CF\u63D0\u4EA4\u591A\u9879\uFF08\u4F20 items=[{key,title,statement,ruleId,inputs},...]\uFF0C\u6700\u591A 30 \u9879\uFF0C\u5355\u6761\u5931\u8D25\u4E0D\u5F71\u54CD\u5176\u4ED6\u9879\uFF09\u3002\u5148 af_knowledge_read(id=ruleId) \u8BFB\u53D6 inputs/inputUnits/params.inputSources\u3002inputs \u6309\u516C\u5F0F\u53D8\u91CF\u63D0\u4F9B\u539F\u59CB Claim \u6216 findingId/metric/period \u5F15\u7528\uFF0C\u540C\u4E3B\u4F53\u3001\u671F\u95F4\u53CA\u89C4\u5B9A\u5355\u4F4D\u3002\u672A\u58F0\u660E scopeContract \u65F6\u5404\u8F93\u5165\u987B\u540C\u53E3\u5F84\uFF1B\u58F0\u660E\u540E\u9010\u53D8\u91CF\u9075\u5B88\u5176\u53E3\u5F84\u89D2\u8272\uFF0C\u5206\u90E8\u4EE5 \u5206\u90E8:\u5B9E\u9645\u5206\u90E8\u540D\u79F0 \u6807\u8BB0\uFF0C\u4E0D\u80FD\u628A\u5408\u5E76\u4E0E\u6BCD\u516C\u53F8\u6DF7\u7528\u3002\u6570\u503C\u884C\u672A\u5E26\u5355\u4F4D\u65F6 unitEvidence \u5F15\u7528\u540C\u4E00\u539F\u6587\u5FEB\u7167\u7684\u771F\u5B9E\u8868\u5934 evidenceId\uFF08\u53EF\u76F4\u63A5\u590D\u7528 material_read/web_fetch \u8FD4\u56DE\u7684 unitHeaderEvidence.evidenceId\uFF09\uFF0C\u53EF\u7701\u7565 quote \u7531\u670D\u52A1\u7AEF\u8BFB\u53D6\uFF0C\u4E0D\u5F97\u8DE8\u5FEB\u7167\u5957\u7528\u8868\u5934\u3002\u89C4\u5219\u53C2\u6570\u4EC5\u9650\u51BB\u7ED3 inputSources \u7684 knowledge_parameter\uFF1A\u63D0\u4F9B metric/unit/entity/period/scope/parameter:{choice,rationale}\uFF0C\u503C\u7531\u51BB\u7ED3\u5206\u7C7B\u751F\u6210\u3002\u60C5\u666F\u5047\u8BBE\u9650\u51BB\u7ED3 inputSources \u7684 scenario_assumption \u5141\u8BB8\u503C\u6216 sensitivity.assumptions.*\uFF1A\u63D0\u4F9B metric/value/unit/entity/period/scope/assumption:{rationale,limitations}\u3002\u53C2\u6570\u4E0E\u5047\u8BBE\u4E0D\u4F20 evidenceId/quote\uFF1B\u670D\u52A1\u5668\u72EC\u7ACB\u767B\u8BB0C\u7EA7\u5206\u6790\u8F93\u5165\u3001\u51BB\u7ED3\u77E5\u8BC6\u8C31\u7CFB\u4E0E\u5BA1\u8BA1\uFF0C\u4E0D\u89C6\u4F5C\u94F6\u884C\u5BA1\u6279\u3001\u7528\u6237\u786E\u8BA4\u6216\u516C\u53F8\u4E8B\u5B9E\u3002\u4E0D\u540C\u53D6\u503C\u7684\u5DF2\u767B\u8BB0\u60C5\u666F\u5047\u8BBE\u53CA\u5BF9\u5E94\u8BA1\u7B97\u7ED3\u679C\u53EF\u4EE5\u5E76\u5217\u6BD4\u8F83\uFF1B\u6BCF\u6863\u4FDD\u7559\u72EC\u7ACB key \u548C\u771F\u5B9E\u5F15\u7528\uFF0C\u4E0D\u8981\u6539\u9020\u516C\u5F0F\u6307\u6807\u540D\u6216\u5220\u6389\u4E00\u6863\u6765\u89C4\u907F\u51B2\u7A81\u3002\u8D22\u52A1\u539F\u503C\u5FC5\u987B\u53D6\u8BC1\u3002\u65E7\u51BB\u7ED3\u5951\u7EA6\u6CA1\u6709\u58F0\u660E\u65F6\uFF0C\u4E0D\u91CD\u590D\u5C1D\u8BD5\u540C\u4E00\u8F93\u5165\uFF1B\u8865\u771F\u5B9E\u8D44\u6599\u6216\u63D0\u51FA\u5177\u4F53\u7528\u6237\u8BF7\u6C42\u3002", typebox_exports.Object({
    key: typebox_exports.Optional(typebox_exports.String()),
    title: typebox_exports.Optional(typebox_exports.String()),
    statement: typebox_exports.Optional(typebox_exports.String()),
    ruleId: typebox_exports.Optional(typebox_exports.String()),
    inputs: typebox_exports.Optional(typebox_exports.Record(typebox_exports.String(), typebox_exports.Union([CalculationClaimSchema, typebox_exports.Object({ findingId: typebox_exports.String(), metric: typebox_exports.String({ description: "\u6307\u6807\u540D\uFF1B\u671F\u95F4\u4E0E\u5206\u90E8\u53E3\u5F84\u5206\u522B\u586B\u5199 period\u3001scope" }), period: typebox_exports.Optional(typebox_exports.String()), scope: typebox_exports.Optional(typebox_exports.String({ description: "\u540C\u5E74\u591A\u4E2A\u5206\u90E8\u65F6\u5FC5\u586B\uFF0C\u7CBE\u786E\u9009\u62E9\u5DF2\u6709 claim \u53E3\u5F84\uFF1B\u4E0D\u6539\u53D8\u539F\u59CB\u53E3\u5F84" })) }), typebox_exports.Object({
      metric: typebox_exports.String(),
      value: typebox_exports.Number(),
      unit: typebox_exports.String(),
      entity: typebox_exports.String(),
      period: typebox_exports.String(),
      scope: typebox_exports.String(),
      assumption: typebox_exports.Object({ rationale: typebox_exports.String(), limitations: typebox_exports.String() })
    }), typebox_exports.Object({
      metric: typebox_exports.String(),
      unit: typebox_exports.String(),
      entity: typebox_exports.String(),
      period: typebox_exports.String(),
      scope: typebox_exports.String(),
      parameter: typebox_exports.Object({ choice: typebox_exports.String(), rationale: typebox_exports.String() })
    })]))),
    items: typebox_exports.Optional(typebox_exports.Array(CalcItemSchema, { minItems: 1, maxItems: 30, description: "\u6279\u91CF\u8BA1\u7B97\u9879\u5217\u8868\uFF08\u6700\u591A 30 \u9879\uFF09\uFF1B\u4E0E\u9876\u5C42\u5355\u6761\u53C2\u6570\u4E8C\u9009\u4E00" }))
  }));
  define("af_finding_commit", "\u8BB0\u5F55\u5E26\u8BC1\u636E\u4E0E\u7ED3\u6784\u5316 claim \u7684\u7ED3\u8BBA\u3002\u6570\u5B57\u5FC5\u987B\u653E claims \u5E76\u7ED1\u5B9A evidenceId\uFF1Bcitations \u53EA\u4F5C\u6EAF\u6E90\uFF0C\u670D\u52A1\u7AEF\u81EA\u884C\u51B3\u5B9A\u5FC5\u67E5\u89C4\u5219\u3002", typebox_exports.Object({
    key: typebox_exports.String(),
    title: typebox_exports.String(),
    statement: typebox_exports.String(),
    evidenceRefs: typebox_exports.Array(typebox_exports.String()),
    claims: typebox_exports.Optional(typebox_exports.Array(ClaimSchema)),
    citations: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
    confidence: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_deliver", "\u4EA4\u4ED8\u5DF2\u5B8C\u6210\u7ED3\u679C\u5E76\u51BB\u7ED3\u91C7\u7528\u7248\u672C\u3002form=answer|calculation|material_check|operation|document|report\u3002answer \u9700 text\uFF1Bcalculation/material_check \u5FC5\u987B\u5F15\u7528\u5DF2\u9A8C\u6536/\u5DF2\u6838\u9A8C\u7ED3\u679C\uFF08\u4EFB\u52A1\u5DF2\u6709\u6709\u6548\u6A21\u5757\u65F6\u4E0D\u80FD\u7701\u7565 resultIds\uFF09\uFF1Boperation \u5FC5\u987B\u63D0\u4F9B\u5B9E\u9645\u6210\u529F\u56DE\u6267 receipt.toolCallId \u548C effect\uFF08\u8BF4\u660E\u6587\u5B57\u4E0D\u80FD\u4EE3\u66FF\u6267\u884C\uFF09\uFF1Bdocument/report \u53EA\u7EC4\u88C5\u5DF2\u5B9A\u7A3F\u6A21\u5757 resultIds\uFF0C\u7981\u6B62\u53E6\u5199\u4E1A\u52A1\u6B63\u6587\uFF0C\u6807\u9898\u5FC5\u987B\u5355\u884C\uFF0C\u8DE8\u6A21\u5757\u6570\u503C\u51B2\u7A81\u4F1A\u9000\u56DE\u3002\u975E\u6587\u6863\u4EA4\u4ED8\u4E0D\u5355\u72EC\u5BA3\u5E03\u6574\u4EFB\u52A1\u5B8C\u6210\uFF0C\u6587\u6863\u5F85\u7528\u6237\u786E\u8BA4\u3002", typebox_exports.Object({
    form: typebox_exports.String({ description: "answer|calculation|material_check|operation|document|report" }),
    title: typebox_exports.Optional(typebox_exports.String()),
    text: typebox_exports.Optional(typebox_exports.String({ description: "\u4EC5 answer \u4F7F\u7528\u7684\u76F4\u63A5\u7B54\u590D\u5185\u5BB9" })),
    checks: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Any(), { description: "\u6750\u6599\u68C0\u67E5\u9879\uFF1B\u4EFB\u52A1\u5DF2\u6709\u6709\u6548\u6A21\u5757\u65F6\u5FC5\u987B\u901A\u8FC7 resultIds \u91C7\u7528" })),
    allowedLiterals: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Any(), { description: "answer/material_check \u7684\u65E5\u671F/\u65F6\u95F4/\u7F16\u53F7\u8C41\u514D\uFF1B\u4EC5\u7ED3\u6784\u5316 {type:date|time|identifier|code,value,source|evidenceId}\uFF1B\u65F6\u95F4 HH:MM[:SS]\uFF0C\u652F\u6301\u666E\u901A/\u65B0\u80FD\u6E90\u8F66\u724C\uFF1B\u4E0D\u63A5\u53D7\u5B57\u7B26\u4E32\u6216\u4E1A\u52A1\u6570\u503C" })),
    receipt: typebox_exports.Optional(typebox_exports.Object({ toolCallId: typebox_exports.String(), effect: typebox_exports.Optional(typebox_exports.String()) }, { description: "\u9886\u57DF\u64CD\u4F5C\u7684\u5B9E\u9645\u56DE\u6267\uFF1B\u5FC5\u987B\u662F\u672C\u4EFB\u52A1\u5DF2\u5B8C\u6210\u7684 plugin_call" })),
    effect: typebox_exports.Optional(typebox_exports.String({ description: "\u672C\u6B21\u64CD\u4F5C\u8981\u6C42\u7684\u4E1A\u52A1\u6548\u679C\uFF08read/write/...\uFF09\uFF0C\u5FC5\u987B\u4E0E\u56DE\u6267\u4E00\u81F4" })),
    resultIds: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u91C7\u7528\u7684\u5DF2\u9A8C\u6536/\u5DF2\u6838\u9A8C\u6A21\u5757\u7ED3\u679C ID\uFF1B\u5FC5\u987B\u662F\u5F53\u524D\u9002\u7528\u7248\u672C" })),
    revisionOf: typebox_exports.Optional(typebox_exports.String({ description: "\u4EC5\u4FEE\u8BA2\u5DF2\u6709\u6210\u679C\u65F6\u586B\u5199\u672C\u4EFB\u52A1\u8BE5\u6210\u679C\u6700\u65B0 deliverableId\uFF1B\u72EC\u7ACB\u7684\u65B0\u95EE\u9898\u4E0D\u586B\uFF0C\u4E0D\u56E0\u4EA4\u4ED8\u5F62\u5F0F\u76F8\u540C\u800C\u66FF\u6362\u65E7\u7B54\u590D\u3002" })),
    sections: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
      title: typebox_exports.String(),
      resultIds: typebox_exports.Array(typebox_exports.String())
    }), { description: "\u4EC5\u6587\u6863\uFF1A\u6309\u7AE0\u8282\u5206\u7EC4\u6A21\u5757\u7ED3\u679C\uFF0C\u4E0D\u63D0\u4F9B\u5219\u6BCF\u4E2A\u6A21\u5757\u4E00\u7AE0\uFF1B\u672A\u4F20\u9876\u5C42 resultIds \u65F6\u91C7\u7528\u5404\u7AE0\u8282 resultIds \u7684\u5E76\u96C6\uFF0C\u5168\u90E8\u4ECD\u987B\u5F53\u524D\u6709\u6548\u4E14\u5DF2\u9A8C\u6536" })),
    note: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_report_render", "\u6309\u4EFB\u52A1\u51BB\u7ED3\u7684\u4EA4\u4ED8\u5951\u7EA6\u6E32\u67D3\u6587\u6863\uFF1A\u4E25\u683C\u4F7F\u7528\u51BB\u7ED3\u6A21\u677F\u3001\u6807\u51C6\u3001\u8BC1\u636E\u548C\u5DF2\u786E\u8BA4 claim\uFF1B\u6B63\u6587\u6570\u5B57\u7528\u53CC\u82B1\u62EC\u53F7 {{claim:<metric>}} \u5F15\u7528\uFF0C\u4E0D\u80FD\u81EA\u9020\u6570\u503C\u3002\u5FC5\u7B54\u7AE0\u8282\u3001\u8868\u683C\u3001\u56FE\u8868\u548C\u8BC4\u4F30\u9879\u7531\u5F53\u524D\u9886\u57DF\u5951\u7EA6\u51B3\u5B9A\uFF0C\u4E0D\u5728\u5DE5\u5177\u63CF\u8FF0\u91CC\u5199\u6B7B\u884C\u4E1A\u6216\u4FE1\u8D37\u8981\u6C42\u3002\u652F\u6301 stage/appendBody/bodyEdits \u5206\u6BB5\u4FDD\u5B58\uFF0C\u6700\u7EC8 useDraft=true \u5408\u6210\uFF1B\u8349\u7A3F\u4E0D\u4F5C\u4EA4\u4ED8\u3002\u7F3A\u5931\u4E8B\u5B9E\u5148\u53D6\u8BC1\u6216\u96C6\u4E2D\u8BE2\u95EE\u7528\u6237\uFF0C\u4E0D\u628A\u672A\u95ED\u73AF\u5360\u4F4D\u5199\u5165\u6B63\u5F0F\u6587\u6863\u3002", typebox_exports.Object({
    title: typebox_exports.String(),
    sections: typebox_exports.Array(typebox_exports.Object({
      key: typebox_exports.String(),
      title: typebox_exports.Optional(typebox_exports.String()),
      body: typebox_exports.Optional(typebox_exports.String()),
      decisionContext: typebox_exports.Optional(typebox_exports.Object({ entity: typebox_exports.String(), period: typebox_exports.String(), scope: typebox_exports.String() }, { description: "\u6B63\u5F0F\u62A5\u544A\u5728 subject \u7AE0\u586B\u5199\u8BC4\u4EF7\u4E3B\u4F53\u3001\u6700\u8FD1\u5B8C\u6574\u5E74\u5EA6\u548C\u5408\u5E76\u53E3\u5F84\uFF1B\u670D\u52A1\u7AEF\u636E\u6838\u5B9E\u4E8B\u5B9E\u88C1\u51B3\u507F\u503A\u95E8\u69DB" })),
      appendBody: typebox_exports.Optional(typebox_exports.String({ description: "\u4EC5 stage=true\uFF0C\u5411\u8BE5\u7AE0\u6B63\u6587\u8FFD\u52A0\u4E00\u4E2A\u5C0F\u8282\uFF0C\u4E0E body \u4E0D\u80FD\u540C\u65F6\u4F7F\u7528" })),
      bodyEdits: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
        oldText: typebox_exports.String({ minLength: 1 }),
        newText: typebox_exports.String(),
        expectedCount: typebox_exports.Optional(typebox_exports.Integer({ minimum: 1, description: "\u539F\u6587\u9884\u671F\u51FA\u73B0\u6B21\u6570\uFF0C\u9ED8\u8BA4 1\uFF1B\u591A\u5904\u66FF\u6362\u5FC5\u987B\u663E\u5F0F\u586B\u5199" }))
      }), { description: "\u4EC5 stage=true\uFF0C\u7CBE\u786E\u66FF\u6362\u5DF2\u4FDD\u5B58\u6B63\u6587\u4E2D\u7684\u5F15\u7528\u6216\u6BB5\u843D\uFF0C\u65E0\u9700\u91CD\u5199\u6574\u7AE0\u3002oldText \u5FC5\u987B\u4E0E\u6700\u65B0\u8349\u7A3F\u4E00\u81F4\uFF1B\u6240\u6709\u4FEE\u6539\u57FA\u4E8E\u540C\u4E00\u539F\u6587\uFF0C\u4E0D\u53EF\u91CD\u53E0\u3002\u6B21\u6570\u4E0D\u7B26\u6216\u5E76\u53D1\u66F4\u65B0\u5219\u6574\u4F53\u62D2\u7EDD\uFF0C\u4FDD\u7559\u539F\u7A3F\u3002\u4E0D\u80FD\u4E0E body/appendBody \u540C\u7528\u3002" })),
      findingIds: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
      status: typebox_exports.Optional(typebox_exports.String()),
      allowedLiterals: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u672C\u7AE0\u8282\u5B8C\u6574\u65E5\u671F\u6216\u7F16\u53F7\u5B57\u9762\u91CF\uFF1B\u4F18\u5148\u4E8E\u9876\u5C42\uFF0C\u7A7A\u6570\u7EC4\u663E\u5F0F\u6E05\u9664\u65E7\u503C\u3002\u4E0D\u80FD\u7528\u4E8E\u653E\u884C\u672A\u7ECF\u6838\u5B9E\u7684\u8D22\u52A1\u6570\u5B57\u3002" })),
      replaceFindingIds: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u4EC5 stage=true\uFF1B\u9ED8\u8BA4 findingIds \u8FFD\u52A0\u3002\u663E\u5F0F true \u65F6\u7528\u672C\u6B21\u6570\u7EC4\u66FF\u6362\u7ED1\u5B9A\uFF0C\u7528\u4E8E\u6838\u67E5\u540E\u6392\u9664\u51B2\u7A81\u7ED3\u8BBA\uFF1B\u4E0D\u66F4\u6539\u5386\u53F2\u7ED3\u8BBA\u6216\u5DF2\u53D1\u5E03\u62A5\u544A" })),
      tables: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
        id: typebox_exports.String(),
        title: typebox_exports.Optional(typebox_exports.String()),
        columns: typebox_exports.Array(typebox_exports.String()),
        rows: typebox_exports.Array(typebox_exports.Array(typebox_exports.Union([
          typebox_exports.Object({ text: typebox_exports.String() }, { additionalProperties: false }),
          typebox_exports.Object({ claim: typebox_exports.String() }, { additionalProperties: false })
        ])))
      }), { description: '\u7ED3\u6784\u5316\u8868\u683C\uFF1B\u6B63\u6587\u7528 {{table:id}} \u5B9A\u4F4D\u4E00\u6B21\u3002\u6BCF\u884C\u4E0E columns \u5217\u6570\u4E00\u81F4\uFF0C\u6570\u503C\u683C\u53EA\u586B {claim:"metric@period#scope!findingId"}\uFF0C\u89E3\u91CA\u683C\u586B {text:"\u5206\u6790"}\uFF0C\u4E0D\u624B\u5199\u6570\u503C\u6216\u91CD\u590D\u5355\u4F4D\u3002\u670D\u52A1\u7AEF\u7EDF\u4E00\u66FF\u6362\u786E\u8BA4\u503C\u3001\u5355\u4F4D\u548C\u5F15\u6587\uFF0C\u6267\u884C\u539F\u6709\u8BC1\u636E\u53CA\u8986\u76D6\u6821\u9A8C\u3002stage \u65F6 tables \u6574\u4F53\u66FF\u6362\uFF0C\u7701\u7565\u4FDD\u7559\u65E7\u8868\u3002' })),
      assessments: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
        obligationId: typebox_exports.String(),
        status: typebox_exports.Union([typebox_exports.Literal("supported"), typebox_exports.Literal("gap"), typebox_exports.Literal("not_applicable")]),
        conclusion: typebox_exports.Optional(typebox_exports.Union([typebox_exports.Literal("meets"), typebox_exports.Literal("violates"), typebox_exports.Literal("unknown"), typebox_exports.Literal("not_applicable")])),
        analysis: typebox_exports.String(),
        impact: typebox_exports.Optional(typebox_exports.String({ description: "\u8BE5\u9879\u6838\u67E5/\u7F3A\u53E3\u5BF9\u5F53\u524D\u4E1A\u52A1\u7ED3\u8BBA\u7684\u5F71\u54CD\uFF08\u901A\u7528\u5B57\u6BB5\uFF1B\u517C\u5BB9\u65E7\u5B57\u6BB5 creditImpact\uFF09" })),
        creditImpact: typebox_exports.Optional(typebox_exports.String({ description: "\u517C\u5BB9\u522B\u540D\uFF1A\u7B49\u4EF7\u4E8E impact\uFF0C\u65B0\u9886\u57DF\u8BF7\u4F18\u5148\u4F7F\u7528 impact" })),
        nextAction: typebox_exports.String(),
        reason: typebox_exports.Optional(typebox_exports.String()),
        findingIds: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String())),
        review: typebox_exports.Optional(typebox_exports.Record(typebox_exports.String(), typebox_exports.String(), { description: "\u6309\u4E49\u52A1 assessmentFields \u586B\u5199\u9010\u9879\u5BA1\u67E5\u5B57\u6BB5\u53CA\u5141\u8BB8\u503C\uFF0C\u5305\u542B\u6570\u503C/\u8BC4\u5206\u72B6\u6001\u6216\u4E8B\u4EF6\u89C2\u5BDF\u7A97\u53E3\uFF1B\u4E0D\u53EF\u7701\u7565\u6216\u628A\u672A\u6838\u5B9E\u586B\u4E3A\u672A\u89E6\u53D1" }))
      }))),
      charts: typebox_exports.Optional(typebox_exports.Array(typebox_exports.Object({
        kind: typebox_exports.Union([typebox_exports.Literal("line"), typebox_exports.Literal("bar"), typebox_exports.Literal("flow")]),
        title: typebox_exports.String(),
        caption: typebox_exports.String({ description: "\u8BFB\u56FE\u7ED3\u8BBA\u3001\u4E1A\u52A1\u5F71\u54CD\u4E0E\u5C40\u9650\uFF1B\u6570\u5B57\u7528 claim \u5360\u4F4D\u7B26" }),
        metrics: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u540C\u6307\u6807\u4E0D\u540C\u671F\u95F4\u7684\u5DF2\u6838\u5B9E metric ID\uFF1B\u4E3B\u4F53\u3001\u5355\u4F4D\u3001\u53E3\u5F84\u5FC5\u987B\u4E00\u81F4" })),
        steps: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "flow \u7684\u4E8C\u81F3\u516D\u6B65\u5B9A\u6027\u8DEF\u5F84\uFF0C\u6BCF\u6B65\u4E0D\u8D85\u8FC7\u56DB\u5341\u5B57" }))
      })))
    })),
    note: typebox_exports.Optional(typebox_exports.String()),
    allowUnreviewedResults: typebox_exports.Optional(typebox_exports.Boolean()),
    assessOnly: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u5B8C\u6574\u53D1\u5E03\u9884\u68C0\uFF0C\u590D\u7528\u53D1\u5E03\u7684\u5168\u90E8\u6821\u9A8C\uFF1B\u5FC5\u987B\u663E\u5F0F\u63D0\u4EA4\u7AE0\u8282\u6216 useDraft=true \u8BFB\u53D6\u5F53\u524D\u8349\u7A3F\u3002\u8FD4\u56DE canPublish\u3001snapshot \u548C\u9010\u9879 issues\uFF1B\u5951\u7EA6\u5141\u8BB8\u65F6\u901A\u8FC7\u5373\u81EA\u52A8\u53D1\u5E03\uFF0C\u9700\u53EA\u8BFB\u9884\u68C0\u987B\u540C\u65F6 autoCompose=false" })),
    autoCompose: typebox_exports.Optional(typebox_exports.Boolean({ description: "assessOnly=true \u65F6\u663E\u5F0F false \u53EA\u505A\u5B8C\u6574\u9884\u68C0\u4E0D\u81EA\u52A8\u53D1\u5E03\uFF1B\u7701\u7565\u65F6\u6309\u51BB\u7ED3\u4EA4\u4ED8\u5951\u7EA6\u81EA\u52A8\u5408\u6210\u3002true \u4E0D\u80FD\u8986\u76D6\u672A\u6388\u6743\u5951\u7EA6\u6216\u672A\u7B54\u590D\u4E1A\u52A1\u95EE\u9898\u3002" })),
    expectedCandidateDigest: typebox_exports.Optional(typebox_exports.String({ description: "\u9884\u68C0\u901A\u8FC7\u540E\u7684 snapshot.candidateDigest\uFF1B\u53D1\u5E03\u65F6\u6821\u9A8C\u5019\u9009\u672A\u53D8\u5316" })),
    stage: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u4FDD\u5B58\u672A\u6821\u9A8C\u7684\u5C0F\u7247\u6BB5\uFF0C\u6309\u7AE0\u8282\u5408\u5E76\u6B63\u6587\u4E0E\u5C65\u7EA6\u8BC4\u4F30\uFF0C\u4E0D\u751F\u6210\u62A5\u544A\u3002\u6700\u7EC8 useDraft=true \u4ECD\u5168\u91CF\u6821\u9A8C" })),
    restorePublishedVersionId: typebox_exports.Optional(typebox_exports.String({ description: "\u4FEE\u8BA2\u5DF2\u53D1\u5E03\u62A5\u544A\u65F6\uFF0C\u5148\u4ECE published_report \u53D6\u5F97\u6700\u65B0 artifactVersionId\uFF0C\u518D\u5355\u72EC\u8C03\u7528 stage=true\u3001sections=[]\u3001\u672C\u5B57\u6BB5\u3002\u670D\u52A1\u7AEF\u6062\u590D\u540C\u9700\u6C42\u7248\u672C\u5B8C\u6574 sourceSections\uFF08\u542B\u5F15\u7528\u3001\u8BC4\u4F30\u3001\u56FE\u8868\uFF09\uFF1B\u5DF2\u6709\u4FEE\u8BA2\u8349\u7A3F\u539F\u6837\u4FDD\u7559\u3002\u65E0\u9700\u6A21\u578B\u6284\u5199\u957F\u62A5\u544A\uFF0C\u6062\u590D\u4E0D\u7B49\u4E8E\u9A8C\u6536\uFF0C\u4ECD\u9700\u5B8C\u6574\u9884\u68C0\u3002" })),
    draft: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u9010\u7AE0\u6821\u9A8C\u5E76\u4FDD\u5B58\uFF1B\u5931\u8D25\u65F6\u4FDD\u7559\u4E3A validated=false \u7684\u672A\u9A8C\u6536\u7247\u6BB5\u5E76\u8FD4\u56DE validation.issues\uFF0C\u6700\u7EC8\u9884\u68C0\u4ECD\u987B\u901A\u8FC7\u3002\u4E0D\u4F1A\u53D1\u5E03\u6216\u5B8C\u6210\u8BA1\u5212" })),
    useDraft: typebox_exports.Optional(typebox_exports.Boolean({ description: "\u5408\u5E76\u672C\u9700\u6C42\u7248\u672C\u5DF2\u4FDD\u5B58\u7AE0\u8282\uFF1Bsections \u53EF\u4E3A\u7A7A\uFF0C\u6700\u7EC8\u5408\u6210\u4ECD\u5B8C\u6574\u6821\u9A8C" })),
    allowedLiterals: typebox_exports.Optional(typebox_exports.Array(typebox_exports.String(), { description: "\u786E\u9700\u51FA\u73B0\u7684\u5B8C\u6574\u65E5\u671F\u3001\u8BC1\u5238/\u653F\u7B56\u7F16\u53F7\u6216\u653F\u7B56\u539F\u6587\u5B57\u9762\u91CF\uFF0C\u5728 note \u8BF4\u660E\u51FA\u5904\u3002\u4E1A\u52A1\u62A5\u544A\u7981\u6B62\u7EAF\u6570\u503C\u767D\u540D\u5355\uFF1B\u4E8B\u5B9E\u548C\u60C5\u666F\u53C2\u6570\u5FC5\u987B\u7528 claim\u3002" }))
  }));
  define("af_archive_report", "\u7533\u8BF7\u5F52\u6863\u62A5\u544A\uFF1B\u670D\u52A1\u7AEF\u7B49\u5F85\u7528\u6237\u5BA1\u6279\u540E\u6267\u884C\u3002", typebox_exports.Object({
    reportVersionId: typebox_exports.String(),
    note: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_scenario_read", "\u8BFB\u53D6\u5F53\u524D\u573A\u666F\u3001\u8349\u7A3F\u3001\u7F3A\u53E3\u3001\u89D2\u8272\u3001\u6765\u6E90\u548C\u6269\u5C55\u72B6\u6001\u3002", Empty);
  define("af_scenario_source_list", "\u5217\u51FA\u5BA2\u6237\u7A7A\u95F4\u7684\u53EF\u9009\u4E1A\u52A1\u8D44\u6599\u53CA\u62BD\u53D6\u72B6\u6001\u3002", Empty);
  define("af_scenario_source_read", "\u5206\u9875\u8BFB\u53D6\u4E00\u4EFD\u4E1A\u52A1\u8D44\u6599\u5E76\u8FD4\u56DE\u5B9A\u4F4D\u3002sourceId, offset?, maxChars?", typebox_exports.Object({
    sourceId: typebox_exports.String(),
    offset: typebox_exports.Optional(typebox_exports.Number()),
    maxChars: typebox_exports.Optional(typebox_exports.Number())
  }));
  define("af_scenario_propose", "\u63D0\u4EA4\u573A\u666F\u8349\u7A3F\u7684\u7ED3\u6784\u5316 patch\u3002patch, draftSeq?, draftId?, manual?", typebox_exports.Object({
    patch: Loosely,
    draftId: typebox_exports.Optional(typebox_exports.String()),
    draftSeq: typebox_exports.Optional(typebox_exports.Number()),
    manual: typebox_exports.Optional(typebox_exports.Boolean())
  }));
  define("af_scenario_validate", "\u6821\u9A8C\u5F53\u524D\u8349\u7A3F\u6216\u6307\u5B9A\u8349\u7A3F\uFF0C\u4E0D\u751F\u6548\u3002", typebox_exports.Object({ draftId: typebox_exports.Optional(typebox_exports.String()) }));
  define("af_scenario_diff", "\u8FD4\u56DE\u8349\u7A3F\u4E0E\u5F53\u524D\u751F\u6548\u914D\u7F6E\u7684\u5DEE\u5F02\u548C\u4EBA\u5DE5\u7EF4\u62A4\u5B57\u6BB5\u3002", typebox_exports.Object({ draftId: typebox_exports.Optional(typebox_exports.String()) }));
  define("af_scenario_apply", "\u5E94\u7528\u7528\u6237\u5DF2\u786E\u8BA4\u7684\u5F53\u524D\u8349\u7A3F\u9884\u89C8\uFF1B\u5FC5\u987B\u6709\u670D\u52A1\u7AEF\u53EF\u9A8C\u8BC1\u7684\u7528\u6237\u6388\u6743\u3002", typebox_exports.Object({
    draftId: typebox_exports.Optional(typebox_exports.String())
  }));
  define("af_extension_inspect", "\u67E5\u8BE2\u5DF2\u4E0A\u4F20\u6269\u5C55\u3001Skill\u3001\u63D2\u4EF6\u548C\u5B89\u88C5/\u8FDE\u63A5\u72B6\u6001\u3002", Empty);
  define("af_extension_bind", "\u5728\u8349\u7A3F\u4E2D\u628A Skill \u7ED1\u5B9A\u5230\u89D2\u8272\u3002roleId, extensionId, draftSeq?", typebox_exports.Object({
    roleId: typebox_exports.String(),
    extensionId: typebox_exports.String(),
    draftSeq: typebox_exports.Optional(typebox_exports.Number())
  }));
  define("af_skill_read", "\u5206\u9875\u8BFB\u53D6\u5DF2\u5B89\u88C5 Skill \u6B63\u6587\u3002extensionId, offset?, maxChars?", typebox_exports.Object({
    extensionId: typebox_exports.String(),
    offset: typebox_exports.Optional(typebox_exports.Number()),
    maxChars: typebox_exports.Optional(typebox_exports.Number())
  }));
  define("af_knowledge_read", "\u8BFB\u53D6\u573A\u666F\u77E5\u8BC6\u7D22\u5F15\u6216\u6B63\u6587\uFF08\u884C\u4E1A\u53E3\u5F84\u3001\u653F\u7B56\u3001\u89C4\u5219\u8BF4\u660E\uFF09\u3002\u4E0D\u4F20 id \u8FD4\u56DE\u7D22\u5F15\uFF1Bkind=contracts \u8BFB\u53D6\u51BB\u7ED3\u6307\u6807\u2192\u65B9\u6CD5\u2192\u5C65\u7EA6\u89C6\u56FE\uFF1B\u4F20 id \u5206\u9875\u8BFB\u6B63\u6587\u3002", typebox_exports.Object({
    id: typebox_exports.Optional(typebox_exports.String()),
    kind: typebox_exports.Optional(typebox_exports.String()),
    offset: typebox_exports.Optional(typebox_exports.Number()),
    maxChars: typebox_exports.Optional(typebox_exports.Number())
  }));
  define("af_plugin_call", "\u8C03\u7528\u5DF2\u7ED1\u5B9A\u4E14\u8FDE\u63A5\u5DF2\u9A8C\u8BC1\u7684\u53EA\u8BFB\u63D2\u4EF6\u64CD\u4F5C\u3002pluginId, operationId, connectionId, args\u3002", typebox_exports.Object({
    pluginId: typebox_exports.String(),
    operationId: typebox_exports.String(),
    connectionId: typebox_exports.String(),
    args: Loosely
  }));
}
module.exports = module.exports.default;
