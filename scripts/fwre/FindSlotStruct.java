import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;

public class FindSlotStruct extends GhidraScript {
    @Override
    public void run() throws Exception {
        Listing listing = currentProgram.getListing();
        InstructionIterator iter = listing.getInstructions(true);
        while (iter.hasNext()) {
            Instruction instr = iter.next();
            String s = instr.toString();
            // Look for 0x900 or 0x908 with lsl #0x5 (stride 32)
            if (s.contains("lsl #0x5") && (s.contains("0x900") || s.contains("0x908") || s.contains("r6") || s.contains("r5"))) {
                println(String.format("0x%08X: %s", instr.getAddress().getOffset(), s));
            }
        }
    }
}
