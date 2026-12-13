import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.scalar.Scalar;

public class FindRefs extends GhidraScript {
    @Override
    public void run() throws Exception {
        Listing listing = currentProgram.getListing();
        InstructionIterator iter = listing.getInstructions(true);
        while (iter.hasNext()) {
            Instruction instr = iter.next();
            for (int i = 0; i < instr.getNumOperands(); i++) {
                Scalar s = instr.getScalar(i);
                if (s != null) {
                    long val = s.getValue();
                    if (val == 0x818 || val == 0x834 || val == 0x810 || val == 0x908) {
                        println(String.format("0x%08X: %s (scalar 0x%X)", 
                            instr.getAddress().getOffset(), instr.toString(), val));
                    }
                }
            }
        }
    }
}
