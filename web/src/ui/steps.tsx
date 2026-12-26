// What to press on the phone. The same words in the dashboard and on the page of a link.
const There = () => (
  <>
    <li>
      Open WhatsApp on the phone. On an iPhone go to <b>Settings</b>, on Android tap the three dots at the top.
    </li>
    <li>
      Choose <b>Linked devices</b>, then <b>Link a device</b>.
    </li>
  </>
);
export const ScanSteps = () => (
  <ol class="steps">
    <There />
    <li>Scan this code.</li>
  </ol>
);
export const PairSteps = () => (
  <ol class="steps">
    <There />
    <li>
      Tap <b>Link with phone number</b> and type the code above.
    </li>
  </ol>
);
