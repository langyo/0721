import { HkDatePicker, HkTimePicker } from "@celestia-island/hikari";
import { defineComponent, type PropType } from "vue";

/**
 * The `datetime-local` field as hikari's two standard pickers: a date
 * (`HkDatePicker`) and a time (`HkTimePicker`) half, one `YYYY-MM-DDTHH:mm`
 * string in and out — the exact shape the native `<input type="datetime-local">`
 * handed the callers before (W577). The EMPTY string stays "not set", so
 * the callers' validation and wire conversion (`fieldToInstant`, the share
 * API's own parse) are untouched.
 *
 * Split/merge rules (the chest A2UI reference shape):
 * - the date half alone is a complete value (`YYYY-MM-DD`): a share that
 *   expires at 00:00 is still an expiry, and `fieldToInstant` reads the
 *   day without a time;
 * - the time half alone is NOT a value: a time needs a day, so it is kept
 *   in the field only once a date exists (and dropped from the emitted
 *   string otherwise, the way a native control cannot express "10:00 on
 *   no day" either);
 * - clearing the date clears the whole value.
 *
 * The two halves are rendered inside the caller's `<label>` (the existing
 * field caption is their accessible name); each picker also carries the
 * caller's `data-testid` suffixes (`<id>-date` / `<id>-time`) so tests
 * can address them.
 */
export default defineComponent({
  name: "DateTimeLocalField",
  props: {
    /** The `YYYY-MM-DDTHH:mm` field value; `""` = not set. */
    modelValue: { type: String as PropType<string>, default: "" },
    /** Both halves are disabled together. */
    disabled: { type: Boolean, default: false },
    /** Test id prefix; the halves get `-date` / `-time` appended. */
    testId: { type: String as PropType<string>, default: undefined },
  },
  emits: {
    "update:modelValue": (_value: string) => true,
  },
  setup(props, { emit }) {
    const split = (value: string): { date: string; time: string } => {
      const [date = "", time = ""] = value.split("T");
      return { date, time };
    };
    return () => {
      const { date, time } = split(props.modelValue);
      const emitDate = (next: string | null): void => {
        const day = next ?? "";
        // Clearing the date clears the whole value; never a bare "T...".
        emit("update:modelValue", day && time ? `${day}T${time}` : day);
      };
      const emitTime = (next: string): void => {
        const minute = next.trim();
        // A time without a day is not a value the callers can parse.
        emit("update:modelValue", date && minute ? `${date}T${minute}` : date);
      };
      return (
        <span class="dt-local-field">
          <HkDatePicker
            modelValue={date || null}
            disabled={props.disabled}
            clearable
            data-testid={props.testId ? `${props.testId}-date` : undefined}
            onUpdate:modelValue={emitDate}
          />
          <HkTimePicker
            modelValue={time}
            disabled={props.disabled || !date}
            placeholder="HH:mm"
            hideLabel
            data-testid={props.testId ? `${props.testId}-time` : undefined}
            onUpdate:modelValue={emitTime}
          />
        </span>
      );
    };
  },
});
