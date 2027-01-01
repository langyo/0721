import { mount } from "@vue/test-utils";
import { describe, expect, it } from "vitest";
import { defineComponent, type PropType } from "vue";

import DateTimeLocalField from "./DateTimeLocalField";

// The hikari pickers are heavy popups; this test pins the FIELD's split and
// merge contract (the part the callers depend on) through the two halves'
// emitted events, stubbing the pickers to plain inputs.
// `data-*` on a component is an attr (Vue never treats it as a prop), so
// the stubs read it from `attrs`; the real hikari pickers forward it the
// same way to their trigger element.
const DatePicker = defineComponent({
  name: "HkDatePicker",
  props: { modelValue: { type: [String, null] as PropType<string | null>, default: null }, disabled: Boolean, clearable: Boolean },
  emits: ["update:modelValue"],
  setup(props, { emit, attrs }) {
    return () => (
      <input
        {...attrs}
        class="dp"
        value={props.modelValue ?? ""}
        onInput={(e: Event) => emit("update:modelValue", (e.target as HTMLInputElement).value || null)}
      />
    );
  },
});
const TimePicker = defineComponent({
  name: "HkTimePicker",
  props: { modelValue: { type: String, default: "" }, disabled: Boolean, placeholder: String, hideLabel: Boolean },
  emits: ["update:modelValue"],
  setup(props, { emit, attrs }) {
    return () => (
      <input
        {...attrs}
        class="tp"
        disabled={props.disabled}
        value={props.modelValue}
        onInput={(e: Event) => emit("update:modelValue", (e.target as HTMLInputElement).value)}
      />
    );
  },
});

const inputOf = (w: ReturnType<typeof mount>, sel: string): HTMLInputElement =>
  w.find(sel).element as HTMLInputElement;

const stubs = { HkDatePicker: DatePicker, HkTimePicker: TimePicker };

describe("DateTimeLocalField", () => {
  it("splits a YYYY-MM-DDTHH:mm value into the date and time halves", () => {
    const w = mount(DateTimeLocalField, { props: { modelValue: "2027-03-04T10:30", testId: "x" }, global: { stubs } });
    expect(inputOf(w, ".dp").value).toBe("2027-03-04");
    expect(inputOf(w, ".tp").value).toBe("10:30");
    expect(w.find('[data-testid="x-date"]').exists()).toBe(true);
    expect(w.find('[data-testid="x-time"]').exists()).toBe(true);
  });

  it("emits a merged value when the date half changes and a time is present", async () => {
    const w = mount(DateTimeLocalField, { props: { modelValue: "2027-03-04T10:30" }, global: { stubs } });
    await w.find(".dp").setValue("2027-05-06");
    expect(w.emitted("update:modelValue")?.[0]).toEqual(["2027-05-06T10:30"]);
  });

  it("emits the bare day when no time is set, and the EMPTY value when the date is cleared", async () => {
    const w = mount(DateTimeLocalField, { props: { modelValue: "" }, global: { stubs } });
    await w.find(".dp").setValue("2027-05-06");
    expect(w.emitted("update:modelValue")?.[0]).toEqual(["2027-05-06"]);
    await w.find(".dp").setValue("");
    expect(w.emitted("update:modelValue")?.[1]).toEqual([""]);
  });

  it("clearing the date drops the time too — never a bare T-prefix", async () => {
    const w = mount(DateTimeLocalField, { props: { modelValue: "2027-05-06T10:30" }, global: { stubs } });
    await w.find(".dp").setValue("");
    expect(w.emitted("update:modelValue")?.[0]).toEqual([""]);
  });

  it("keeps the time half disabled until a date exists", () => {
    const w = mount(DateTimeLocalField, { props: { modelValue: "" }, global: { stubs } });
    expect(inputOf(w, ".tp").disabled).toBe(true);
  });

  it("emits a merged value when the time half changes", async () => {
    const w = mount(DateTimeLocalField, { props: { modelValue: "2027-05-06" }, global: { stubs } });
    await w.find(".tp").setValue("23:59");
    expect(w.emitted("update:modelValue")?.[0]).toEqual(["2027-05-06T23:59"]);
  });
});
