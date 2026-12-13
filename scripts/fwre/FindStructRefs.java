import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.scalar.Scalar;

public class FindStructRefs extends GhidraScript {
    @Override
    public void run() throws Exception {
        Listing listing = currentProgram.getListing();
        InstructionIterator iter = listing.getInstructions(true);
        while (iter.hasNext()) {
            Instruction instr = iter.next();
            // Look for instructions with 44 or 0x2c (stride) or 11
            String s = instr.toString();
            if (s.contains("0x2c") || s.contains("0xb") || s.contains("0x918") || s.contains("0x908") || s.contains("0x900")) {
                println(String.format("0x%08X: %s", instr.getAddress().getOffset(), s));
            }
        }
    }
}
